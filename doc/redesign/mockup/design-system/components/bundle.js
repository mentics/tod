/* @ds-bundle: {"format":4,"namespace":"TodZ","components":[{"name":"Window"},{"name":"CommandPalette"},{"name":"ConfigStrip"},{"name":"CollectionRow"},{"name":"DecisionCard"},{"name":"Button"},{"name":"Badge"},{"name":"StatusIcon"},{"name":"ChatIcon"},{"name":"IntegerField"},{"name":"GraphView"},{"name":"Shepherd"},{"name":"ResolveBlockers"}]} */
(function () {
  'use strict';
  var SPIN = (function () { var o = ''; for (var i = 0; i < 8; i++) { var a = i * Math.PI / 4, c = Math.cos(a), sn = Math.sin(a); o += '<path d="M' + (8 + 3.4 * c).toFixed(2) + ' ' + (8 + 3.4 * sn).toFixed(2) + 'L' + (8 + 6.2 * c).toFixed(2) + ' ' + (8 + 6.2 * sn).toFixed(2) + '" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" opacity="' + ((i + 1) / 8).toFixed(3) + '"/>'; } return o; })();
  var P = {
    task: '<rect x="2.5" y="2.5" width="11" height="11" rx="3" fill="none" stroke="currentColor" stroke-width="1.3" stroke-dasharray="2.4 1.7"/>',
    taskDone: '<rect x="2" y="2" width="12" height="12" rx="3.2" fill="currentColor"/><path d="M5.1 8.2l1.9 1.8 3.9-3.9" fill="none" style="stroke:var(--window)" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>',
    chatWorking: '<path d="M2.5 3h11v8h-6l-3 2.5V11h-2z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/><g class="z-spin-g">' + (function () { var o = ''; for (var i = 0; i < 6; i++) { var a = i * Math.PI / 3, c = Math.cos(a), sn = Math.sin(a); o += '<path d="M' + (8 + 1.1 * c).toFixed(2) + ' ' + (7 + 1.1 * sn).toFixed(2) + 'L' + (8 + 2.6 * c).toFixed(2) + ' ' + (7 + 2.6 * sn).toFixed(2) + '" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" opacity="' + ((i + 1) / 6).toFixed(2) + '"/>'; } return o; })() + '</g>',
    chatUnseen: '<path d="M2.5 3h11v8h-6l-3 2.5V11h-2z" fill="currentColor" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/>',
    spin: SPIN,
    'st-input': '<circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M6.3 6.4a1.8 1.8 0 1 1 2.5 1.6c-.5.2-.8.6-.8 1.1v.4" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/><circle cx="8" cy="11.4" r=".85" fill="currentColor"/>',
    'st-approval': '<path d="M8 1.6l1.7 1.3 2.1-.2.7 2 1.7 1.3-.7 2 .7 2-1.7 1.3-.7 2-2.1-.2L8 14.4l-1.7-1.3-2.1.2-.7-2-1.7-1.3.7-2-.7-2 1.7-1.3.7-2 2.1.2z" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round"/><path d="M5.7 8.1l1.6 1.5 3-3.1" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>',
    'st-plan': '<circle cx="3.5" cy="4.5" r="1" fill="currentColor"/><circle cx="3.5" cy="8" r="1" fill="currentColor"/><circle cx="3.5" cy="11.5" r="1" fill="currentColor"/><path d="M6.5 4.5h7M6.5 8h7M6.5 11.5h4.5" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>',
    'st-waiting': '<circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M8 4.8V8l2.2 1.4" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>',
    'st-done': '<path d="M3 8.6l3.2 3.1L13 4.6" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>',
    'st-failed': '<circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M5.9 5.9l4.2 4.2M10.1 5.9l-4.2 4.2" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>',
    'st-blocked': '<circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M3.8 12.2l8.4-8.4" stroke="currentColor" stroke-width="1.3"/>',
    'st-stalled': '<circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" stroke-width="1.4" stroke-dasharray="3.1 2.3"/><path d="M8 5v3.4M8 10.8v.1" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>',
    shepherd: '<path d="M5.5 14V5.6a3 3 0 1 1 6 0c0 1.3-.9 2-1.9 2" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>',
    unblock: '<circle cx="6.3" cy="5" r="2.5" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M2 13.2a4.3 4.3 0 0 1 8.2-1.8M10.4 8.6l1.5 1.5 2.6-3" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>',
    'st-limited': '<path d="M4 2.5h8M4 13.5h8M5 2.5c0 2.8 6 2.7 6 5.5s-6 2.7-6 5.5M11 2.5c0 2.8-6 2.7-6 5.5s6 2.7 6 5.5" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round"/>',
    x: '<path d="M4.5 4.5l7 7M11.5 4.5l-7 7" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>',
    dock: '<rect x="2.5" y="3" width="11" height="10" rx="2" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M10 3v10" stroke="currentColor" stroke-width="1.3"/>',
    float: '<rect x="2.5" y="5.5" width="8" height="7" rx="1.6" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M6.5 3h7v7" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/>',
    terminal: '<path d="M2 3h12v10H2zM4.5 6l2 2-2 2M8.5 10.5h3" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>',
    chatNew: '<path d="M2.5 3h11v8h-6l-3 2.5V11h-2z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/><path d="M8 4.8v4.4M5.8 7h4.4" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>',
    chat: '<path d="M2.5 3h11v8h-6l-3 2.5V11h-2z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/>',
    check: '<path d="M3 8.6l3.2 3.1L13 4.6" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>',
    minus: '<path d="M3.5 8h9" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>',
    req: '<circle cx="8" cy="8" r="5.5" fill="none" stroke="currentColor" stroke-width="1.3"/><circle cx="8" cy="8" r="2" fill="currentColor"/>',
    con: '<path d="M8 2l5 2v4c0 3-2.2 5-5 6-2.8-1-5-3-5-6V4z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/>',
    comp: '<path d="M8 2l5.5 3v6L8 14l-5.5-3V5z M2.5 5L8 8l5.5-3M8 8v6" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round"/>',
    lesson: '<path d="M8 1.8a4.4 4.4 0 0 0-2.5 8V12h5V9.8A4.4 4.4 0 0 0 8 1.8zM6 14h4" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/>',
    inspect: '<rect x="2.5" y="2.5" width="11" height="11" rx="2" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M5 6h6M5 8.5h4M5 11h5" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/>',
    keyboard: '<rect x="1.5" y="4" width="13" height="8.5" rx="1.8" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M4 6.8h.01M6.5 6.8h.01M9 6.8h.01M11.5 6.8h.01M5 9.8h6" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>',
    split: '<rect x="2.5" y="3" width="11" height="10" rx="2" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M7.5 3v10M7.5 8h6" stroke="currentColor" stroke-width="1.3"/>',
    up: '<path d="M4 10l4-4 4 4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>',
    undo: '<path d="M3 6.5h6.5a3.5 3.5 0 0 1 0 7H6M5.5 4L3 6.5 5.5 9" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>',
    alert: '<path d="M8 2.5l6 10.5H2z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/><path d="M8 6.5v3M8 11.2v.1" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>',
    gear: '<path d="M6.77 3.57L6.93 1.79L9.07 1.79L9.23 3.57L10.27 4.00L11.64 2.86L13.14 4.36L12.00 5.73L12.43 6.77L14.21 6.93L14.21 9.07L12.43 9.23L12.00 10.27L13.14 11.64L11.64 13.14L10.27 12.00L9.23 12.43L9.07 14.21L6.93 14.21L6.77 12.43L5.73 12.00L4.36 13.14L2.86 11.64L4.00 10.27L3.57 9.23L1.79 9.07L1.79 6.93L3.57 6.77L4.00 5.73L2.86 4.36L4.36 2.86L5.73 4.00Z" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round"/><circle cx="8" cy="8" r="1.9" fill="none" stroke="currentColor" stroke-width="1.2"/>',
    flow: '<circle cx="3.5" cy="4" r="1.8" fill="none" stroke="currentColor" stroke-width="1.3"/><circle cx="12.5" cy="4" r="1.8" fill="none" stroke="currentColor" stroke-width="1.3"/><circle cx="8" cy="12" r="1.8" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M5.3 4h5.4M11.6 5.6L9 10.4M4.4 5.6L7 10.4" stroke="currentColor" stroke-width="1.2"/>',
    coll: '<path d="M2.5 4h11M2.5 8h11M2.5 12h7" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>',
    cmd: '<path d="M4 5l3 3-3 3M8.5 11.5h4" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>',
    chevR: '<path d="M6 4l4 4-4 4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>',
    chevD: '<path d="M4 6l4 4 4-4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>',
    plus: '<path d="M8 3v10M3 8h10" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>',
    slash: '<circle cx="8" cy="8" r="5.5" fill="none" stroke="currentColor" stroke-width="1.4"/><path d="M4.2 11.8l7.6-7.6" stroke="currentColor" stroke-width="1.4"/>',
    search: '<circle cx="7" cy="7" r="4.5" fill="none" stroke="currentColor" stroke-width="1.4"/><path d="M10.5 10.5L14 14" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>',
    pin: '<path d="M6 2h4l-.5 4 2.5 2.5H4L6.5 6zM8 8.5V14" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/>',
    pinOn: '<path d="M6 2h4l-.5 4 2.5 2.5H4L6.5 6z" fill="currentColor"/><path d="M8 8.5V14" stroke="currentColor" stroke-width="1.3"/>',
    more: '<circle cx="3.5" cy="8" r="1.2" fill="currentColor"/><circle cx="8" cy="8" r="1.2" fill="currentColor"/><circle cx="12.5" cy="8" r="1.2" fill="currentColor"/>',
    send: '<path d="M8 13V3M4 7l4-4 4 4" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>',
    clip: '<path d="M11 6.5L7 10.5a1.8 1.8 0 0 1-2.5-2.5L9 3.5a3 3 0 0 1 4.2 4.2L8.5 12.5" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>',
    history: '<path d="M2.5 8a5.5 5.5 0 1 0 1.6-3.9M2.5 2.5v2.5H5M8 5v3l2 1.5" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>',
    pen: '<path d="M10.5 2.5l3 3-8 8H2.5v-3z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/>',
    sun: '<circle cx="8" cy="8" r="3" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M8 1.5v1.5M8 13v1.5M1.5 8H3M13 8h1.5M3.4 3.4l1 1M11.6 11.6l1 1M3.4 12.6l1-1M11.6 4.4l1-1" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>',
    moon: '<path d="M13 9.5A5.5 5.5 0 0 1 6.5 3a5.5 5.5 0 1 0 6.5 6.5z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/>',
    spark: '<path d="M8 2l1.4 4.6L14 8l-4.6 1.4L8 14l-1.4-4.6L2 8l4.6-1.4z" fill="currentColor"/>',
    link: '<path d="M6.5 9.5l3-3M7 4.5l1-1a2.5 2.5 0 0 1 3.5 3.5l-1 1M9 11.5l-1 1A2.5 2.5 0 0 1 4.5 9l1-1" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>',
    tag: '<path d="M2.5 2.5h5l6 6-5 5-6-6z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/><circle cx="5.3" cy="5.3" r="1" fill="currentColor"/>'
  };
  function icon(n, cls) { return '<span class="z-ic ' + (cls || '') + '"><svg viewBox="0 0 16 16">' + (P[n] || '') + '</svg></span>'; }
  function esc(s) { return String(s == null ? '' : s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;'); }
  var TYPE_ICON = { Task: 'task', Requirement: 'req', Constraint: 'con', Component: 'comp', Lesson: 'lesson' };
  var STATUS = { 'Working': 'working', 'Needs decision': 'input', 'Approval': 'approval', 'Planning': 'plan', 'Waiting': 'waiting', 'Done': 'done', 'Failed': 'failed', 'Blocked': 'blocked', 'Limited': 'limited', 'Stalled': 'stalled' };
  var STATUS_TONE = { working: '', input: 'info', approval: 'warning', plan: 'accent', waiting: '', done: 'success', failed: 'danger', blocked: 'danger', limited: 'warning', stalled: 'warning' };

  /* status as an icon; colour only reinforces it (CON-VISUAL-01, -04) */
  function StatusIcon(p) { var k = STATUS[p.status] || p.status; if (!k) return ''; return '<span class="z-st ' + k + '" role="img" aria-label="' + esc(p.status) + '"' + (p.tip === false ? '' : ' title="' + esc(p.status) + '"') + '>' + icon(k === 'working' ? 'spin' : 'st-' + k, k === 'working' ? 'z-spin' : '') + '</span>'; }
  function Badge(p) { return '<span class="z-badge ' + (p.tone || '') + '">' + (p.icon ? StatusIcon({ status: p.icon, tip: false }) : '') + esc(p.label) + '</span>'; }
  function Button(p) {
    return '<button class="z-btn ' + (p.variant || '') + (p.size ? ' ' + p.size : '') + '"' + (p.act ? ' data-act="' + p.act + '"' : '') + (p.arg != null ? ' data-arg="' + esc(p.arg) + '"' : '') + (p.title ? ' title="' + esc(p.title) + '"' : '') + (p.disabled ? ' disabled' : '') + '>' +
      (p.icon ? icon(p.icon) : '') + (p.label ? esc(p.label) : '') + (p.kbd ? '<span class="z-kbd">' + esc(p.kbd) + '</span>' : '') + (p.hint ? '<span class="z-hint" aria-hidden="true">' + esc(p.hint) + '</span>' : '') + '</button>';
  }
  function chipHtml(c, sel, i) {
    var inner = c.kind === 'filter' ? '<span class="f">' + esc(c.f) + '</span><span class="op">' + esc(c.op) + '</span>' + esc(c.v) : esc(chipText(c));
    return '<span class="z-chip' + (c.kind !== 'filter' ? ' arr' : '') + (sel ? ' sel' : '') + '" data-act="chip" data-arg="' + i + '">' + inner + '</span>';
  }
  function chipText(c) {
    if (c.kind === 'filter') return c.f + ' ' + c.op + ' ' + c.v;
    if (c.kind === 'sort') return 'Sort by ' + c.f + (c.dir === 'desc' ? ' descending' : '');
    if (c.kind === 'group') return 'Group by ' + c.f;
    if (c.kind === 'nest') return 'Nest by ' + c.f;
    if (c.kind === 'show') return 'Show ' + c.fields.join(', ');
    return '';
  }
  /* ---------- Settings, as data ----------
     Every page renders from this list and doc/redesign/settings.md mirrors it, so a setting is added once.
     t: switch | seg | select | int | text | path | secret | multi | order | agent | list | action | info | keys
     d: default · v: the mock's starting value when it differs · need: [key, why it is off until then] · adv: rarely changed */
  var ON_OFF = [true, false];
  var PROVIDERS = ['Claude', 'Cursor', 'OpenAI', 'Google'];
  var AGENT_MODELS = { Claude: ['Default', 'Best', 'Fable', 'Opus', 'Sonnet', 'Haiku'], Cursor: ['Fable tier', 'Opus tier', 'Sonnet tier', 'Haiku tier', 'Composer 2.5'], OpenAI: ['Fable tier', 'Opus tier', 'Sonnet tier', 'Haiku tier'], Google: ['Fable tier', 'Opus tier', 'Sonnet tier', 'Haiku tier'] };
  var EFFORTS = { Claude: ['Auto', 'Low', 'Medium', 'High', 'Extra high', 'Max'], other: ['Low', 'Medium', 'High', 'Extra high', 'Max'] };
  var PHASES = ['Proposed', 'Design', 'Planning', 'Ready', 'Active', 'Verifying', 'Review', 'PR', 'PR draft', 'PR review', 'Approved', 'Merged', 'Released', 'Learn', 'Done'];
  var HOURS = []; for (var hh = 0; hh <= 24; hh++) HOURS.push((hh < 10 ? '0' : '') + hh + ':00');
  var NOTIFY = [['off', 'Off'], ['app', 'In tod'], ['desktop', 'Desktop']];
  var SETTINGS = [
    { id: 'appearance', group: 'You', title: 'Appearance', about: 'How tod looks.', sections: [
      { rows: [
        { k: 'theme', l: 'Theme', h: 'Monochrome uses no colour; greyed out still means inactive.', t: 'seg', o: [['dark', 'Dark'], ['light', 'Light'], ['mono', 'Monochrome']], d: 'dark' },
        { k: 'hoverDelay', l: 'Hover delay', h: 'How long to hover before information appears.', t: 'int', d: 500, min: 0, max: 5000, u: 'ms' }
      ] }
    ] },
    { id: 'general', group: 'You', title: 'General', about: 'The window, and the apps tod hands things to.', sections: [
      { title: 'Window', rows: [
        { k: 'onTop', l: 'Keep tod above other windows', h: 'Windows only.', t: 'switch', d: false }
      ] },
      { title: 'Opens with', rows: [
        { k: 'terminal', l: 'Terminal', h: 'Where shells and handed-off agent sessions open.', t: 'path', ph: 'The system’s terminal', d: '', v: 'Ghostty' },
        { k: 'browser', l: 'Design browser', h: 'Browser for the visual design window.', t: 'path', ph: 'Find Chrome', d: '' },
        { k: 'links', l: 'Open tod:// links in this app', h: 'Links to items in documents, chats and tickets.', t: 'action', b: 'Use this app', busy: 'Registering…', done: 'Links open in this app', st: 'Links open in another copy of tod' }
      ] }
    ] },
    { id: 'notify', group: 'You', title: 'Notifications', about: 'What tod tells you about, and how. A notification names the task, and clicking it opens it.', sections: [
      { title: 'Tell me when', note: 'In tod shows a short message in the window. Desktop also reaches you in other apps.', rows: [
        { k: 'nDecision', l: 'A decision needs me', h: 'A task can’t go on without your answer.', t: 'seg', o: NOTIFY, d: 'desktop' },
        { k: 'nStopped', l: 'Work failed or stopped', h: 'tod has run out of things to try.', t: 'seg', o: NOTIFY, d: 'desktop' },
        { k: 'nIncident', l: 'A service or sign-in is down', h: 'Once for the problem, not once for each task it holds up.', t: 'seg', o: NOTIFY, d: 'desktop' },
        { k: 'nReply', l: 'A chat reply is ready', h: 'Only for a conversation you are not looking at.', t: 'seg', o: NOTIFY, d: 'desktop' },
        { k: 'nReview', l: 'A pull request is ready for a person', h: 'Everything tod can do on it is done.', t: 'seg', o: NOTIFY, d: 'app' },
        { k: 'nDone', l: 'A task is done', h: 'It finished its workflow.', t: 'seg', o: NOTIFY, d: 'app' },
        { k: 'nMetric', l: 'A metric passes its alert', h: 'The limit is set on the metric’s view.', t: 'seg', o: NOTIFY, d: 'app' },
        { k: 'nSuggest', l: 'tod suggests something', h: 'Follow-up work, or a change to its own guidance.', t: 'seg', o: NOTIFY, d: 'off' }
      ] },
      { title: 'Desktop notifications', rows: [
        { k: 'nPerm', l: 'Permission', h: 'macOS decides whether tod may show them.', t: 'action', b: 'Open notification settings', busy: 'Opening…', done: 'Opened. Allow terminal-notifier in the list.', st: 'Check that terminal-notifier is allowed' },
        { k: 'nTest', l: 'Test sending', h: 'Sends one notification through tod’s background service, as a real one goes.', t: 'action', b: 'Send a test notification', busy: 'Sending…', done: 'Sent. If nothing appeared, check Permission.', st: '' },
        { k: 'nAway', l: 'Only when tod isn’t in front', h: 'In front, they wait, and show in tod meanwhile.', t: 'switch', d: true },
        { k: 'nSound', l: 'Play a sound', h: 'The system’s notification sound.', t: 'switch', d: false },
        { k: 'nBadge', l: 'Count on the app icon', h: 'How many decisions are waiting.', t: 'switch', d: true },
        { k: 'nGroup', l: 'Wait to group', h: 'Several within this time arrive as one. 0 sends each at once.', t: 'int', d: 10, min: 0, max: 600, u: 's' }
      ] },
      { title: 'Ways to be told', note: 'Desktop only for now. Slack will be added later.', rows: [
        { k: 'nAdDesktop', l: 'Desktop delivery', h: 'macOS notifications through terminal-notifier: a click opens the task and a settled one is cleared.', t: 'info', v: 'Available' },
        { k: 'nAdSlack', l: 'Slack delivery', h: 'Not built yet.', t: 'info', v: 'Not available' }
      ] },
      { title: 'Quiet hours', rows: [
        { k: 'nQuiet', l: 'Use quiet hours', h: 'Desktop notifications wait, then arrive as one summary.', t: 'switch', d: false },
        { k: 'nQuietFrom', l: 'From', h: 'When they start.', t: 'select', o: HOURS, d: '22:00', need: ['nQuiet', 'Turn on quiet hours first'] },
        { k: 'nQuietTo', l: 'Until', h: 'When they end.', t: 'select', o: HOURS, d: '08:00', need: ['nQuiet', 'Turn on quiet hours first'] }
      ] }
    ] },
    { id: 'keys', group: 'You', title: 'Keyboard shortcuts', about: 'Shortcuts that work anywhere in the window. Keys inside a panel, such as arrows, Space and Esc, are fixed; F1 shows them.', sections: [
      { title: 'Anywhere', rows: [
        { k: 'kSearch', l: 'Search tod', h: 'Items, collections, commands and settings.', t: 'keys', d: '⌘K' },
        { k: 'kSettings', l: 'Open or close Settings', h: 'Same as the gear in the title bar.', t: 'keys', d: '⌘,' },
        { k: 'kUndo', l: 'Undo', h: 'In a text field, undoes typing.', t: 'keys', d: '⌘Z' },
        { k: 'kRedo', l: 'Redo', h: 'Puts back what you undid.', t: 'keys', d: '⌘⇧Z' },
        { k: 'kHelp', l: 'Show the keys that work here', h: 'They change with what has focus.', t: 'keys', d: 'F1' },
        { k: 'kHelpSlot', l: 'Dock the keys in a slot', h: 'Stays open and follows focus.', t: 'keys', d: '⇧F1' }
      ] },
      { title: 'Views and slots', rows: [
        { k: 'kViews', l: 'Switch view', h: 'Also creates, renames and deletes views.', t: 'keys', d: '⌘⌥V' },
        { k: 'kFollow', l: 'What a panel follows', h: 'For an inspector or a conversation.', t: 'keys', d: '⌘⌥P' },
        { k: 'kLayout', l: 'Layout menu', h: 'Split, span, resize or remove the slot.', t: 'keys', d: '⌘⌥L' },
        { k: 'kPanel', l: 'Choose this slot’s panel', h: 'A collection, the inspector, a conversation and more.', t: 'keys', d: '⌘P' },
        { k: 'kMove', l: 'Move between slots', h: 'With any arrow.', t: 'keys', d: '⌘⌥ arrows', fam: true },
        { k: 'kEdge', l: 'Resize the slot', h: 'With any arrow.', t: 'keys', d: '⌘⌥⇧ arrows', fam: true },
        { k: 'kSplitR', l: 'Split right', h: 'Adds a slot beside this one.', t: 'keys', d: '', run: 'Split Right' },
        { k: 'kSplitB', l: 'Split below', h: 'Adds a slot under this one.', t: 'keys', d: '', run: 'Split Below' },
        { k: 'kRemove', l: 'Remove the slot', h: 'Its space goes to the slots around it.', t: 'keys', d: '', run: 'Remove Slot' },
        { k: 'kNewView', l: 'New view', h: 'Starts from the current one, or empty.', t: 'keys', d: '', run: 'New View…' }
      ] },
      { title: 'Panels', rows: [
        { k: 'kActivity', l: 'Show Activity', h: 'What you did, to undo or redo.', t: 'keys', d: '', run: 'Activity' },
        { k: 'kNewColl', l: 'New collection', h: 'In a collection panel.', t: 'keys', d: '', run: 'New collection' },
        { k: 'kSend', l: 'Send the message', h: 'While writing to an agent.', t: 'keys', d: '⌘↵' }
      ] },
      { rows: [
        { k: 'keysReset', l: 'All shortcuts', h: 'Puts every shortcut back to its default. You can undo this.', t: 'action', b: 'Reset all', now: true, st: '' }
      ] }
    ] },
    { id: 'agents', group: 'Agents', title: 'Agents', about: 'Which agents do the work, and how many at once. A task or a workflow step can override the agent.', sections: [
      { title: 'Providers', note: 'tod uses the first one that has usage left.', rows: [
        { k: 'providers', l: 'Provider order', h: 'Remove a provider to keep tod from using it.', t: 'order', o: PROVIDERS, d: ['Claude'], v: ['Claude', 'OpenAI'], dv: 'Ordered list of providers' }
      ] },
      { title: 'Defaults', rows: [
        { k: 'defaultAgent', l: 'Coding agent', h: 'For work started from a task.', t: 'agent', d: ['Claude', 'Default', 'Auto'], dv: 'Provider, model, effort' },
        { k: 'chatAgent', l: 'Chat agent', h: 'For conversations you start.', t: 'agent', d: ['Claude', 'Default', 'Auto'], v: ['Claude', 'Opus', 'High'], dv: 'Provider, model, effort' }
      ] },
      { title: 'Limits', rows: [
        { k: 'parallel', l: 'Sessions at once', h: 'Most agent sessions a batch job runs together.', t: 'int', d: 4, min: 1, max: 16 },
        { k: 'context', l: 'Context budget', h: 'A conversation starts a fresh session once it passes this.', t: 'int', d: 100000, min: 1000, u: 'tokens' }
      ] },
      { title: 'Adapters', adv: true, note: 'The programs tod talks to each agent through.', rows: [
        { k: 'claudeAdapter', l: 'Claude adapter', h: 'Installed for tod only, or found on PATH.', t: 'action', b: 'Check', busy: 'Checking…', done: 'Up to date · 0.14.2', st: 'Installed · 0.14.2' },
        { k: 'codexAdapter', l: 'Codex adapter', h: 'Installed for tod only, or found on PATH.', t: 'action', b: 'Install', busy: 'Installing…', done: 'Installed · 0.9.0', st: 'Not installed' }
      ] }
    ] },
    { id: 'accounts', group: 'Agents', title: 'Accounts', about: 'Every sign-in and key in one place. Secrets are kept in the system keychain, can be replaced or removed, and are never shown again.', sections: [
      { title: 'Work tracking and code', rows: [
        { k: 'linearKey', l: 'Linear', h: 'API key for tickets and Linear collections. A task’s environment can use another.', t: 'secret', v: true },
        { k: 'githubTokens', l: 'GitHub', h: 'A token for each repository or owner. The most specific match is used.', t: 'list', one: 'repository', name: 'repo', sum: ['token'], d: [], v: [{ repo: 'acme/*', token: true }, { repo: 'acme/ui', token: true }], f: [
          { k: 'repo', l: 'Repository', t: 'text', ph: 'owner/repo, owner/* or *', re: '^(\\*|[\\w.-]+/(\\*|[\\w.-]+))$', msg: 'Write owner/repo, owner/* or *' }, { k: 'token', l: 'Token', t: 'secret' } ] }
      ] },
      { title: 'Agents in the cloud', note: 'Agents on this computer use their own sign-in.', rows: [
        { k: 'claudeToken', l: 'Claude subscription', h: 'The token from claude setup-token.', t: 'secret', get: 'Get a token', v: true },
        { k: 'codexShared', l: 'Use this computer’s Codex sign-in', h: 'Copies the current ChatGPT sign-in to each new sandbox.', t: 'switch', d: false },
        { k: 'codexToken', l: 'Codex subscription', h: 'Access token from your ChatGPT workspace. Used before the API key.', t: 'secret', off: ['codexShared', 'Not used while this computer’s sign-in is shared'] },
        { k: 'codexKey', l: 'Codex API key', h: 'Bills the OpenAI API project.', t: 'secret', off: ['codexShared', 'Not used while this computer’s sign-in is shared'] }
      ] },
      { title: 'Sites behind Cloudflare Access', rows: [
        { k: 'accessApps', l: 'Sites', h: 'Agents in the cloud can open these as you.', t: 'list', one: 'site', name: 'url', sum: ['signed'], d: [], v: [{ url: 'https://dagster.acme.com', signed: 'Signed in' }], f: [
          { k: 'url', l: 'Address', t: 'text', ph: 'https://app.example.com', re: '^https://\\S+\\.\\S+$', msg: 'Start with https://' }, { k: 'signed', l: 'Sign-in', t: 'action', b: 'Sign in', busy: 'Waiting for your browser…', done: 'Signed in', st: 'Not signed in' } ] }
      ] },
      { title: 'Storage', adv: true, rows: [
        { k: 'credFiles', l: 'Keep secrets in encrypted files', h: 'Instead of the system keychain.', t: 'switch', d: false }
      ] }
    ] },
    { id: 'locations', group: 'Workspaces', title: 'Locations', about: 'Where a task’s files come from. A task picks one, and everything under it inherits the choice.', sections: [
      { rows: [
        { k: 'locations', l: 'Locations', h: '', dh: 'Each has a name and says where a task’s files are made.', t: 'list', one: 'location', name: 'name', sum: ['runs', 'repo', 'used'], d: [], v: [
          { name: 'Main repository', runs: 'This computer', repo: '~/dev/acme', worktree: true, used: '12 tasks' },
          { name: 'Dev container', runs: 'Dev container', repo: '/workspace', container: 'acme-dev', mounted: false, worktree: true, treehouse: '', used: '4 tasks' },
          { name: 'Cloud', runs: 'Cloud sandbox', repo: 'https://github.com/acme/flagship', from: 'Repository’s golden sandbox', used: '7 tasks' } ], f: [
          { k: 'name', l: 'Name', t: 'text', ph: 'Main repository' },
          { k: 'runs', l: 'Runs in', t: 'seg', o: ['This computer', 'Dev container', 'Cloud sandbox'], d: 'This computer' },
          { k: 'repo', l: 'Repository', h: 'A folder, or a GitHub address for a cloud sandbox.', t: 'path', ph: '~/dev/project' },
          { k: 'container', l: 'Container', t: 'select', o: ['acme-dev', 'acme-api', 'postgres-tools'], d: 'acme-dev', when: ['runs', 'Dev container'] },
          { k: 'mounted', l: 'Repository is on this computer', h: 'Mounted into the container; git runs here.', t: 'switch', d: false, when: ['runs', 'Dev container'] },
          { k: 'from', l: 'Starts from', t: 'select', o: ['Repository’s golden sandbox', 'Default image', 'Another image', 'Another sandbox'], d: 'Repository’s golden sandbox', when: ['runs', 'Cloud sandbox'] },
          { k: 'worktree', l: 'A worktree for each task', t: 'switch', d: true, unless: ['runs', 'Cloud sandbox'] },
          { k: 'treehouse', l: 'Treehouse in the container', t: 'path', ph: 'The one on the container’s PATH', when: ['runs', 'Dev container'] } ] }
      ] },
      { title: 'Branches and worktrees', rows: [
        { k: 'branch', l: 'Branch name', h: 'For a task with no branch yet. Uses {slug}, {title}, {ticket}, {ticket_lower} and {id}; [ ] is left out when empty.', t: 'text', d: 'task/{slug}', re: '\\{(slug|title|ticket|ticket_lower|id)\\}', msg: 'Include at least one variable, such as {slug}', eg: function (v) { return 'task: ' + v.replace(/[\[\]]/g, '').replace('{slug}', 'eng-512-exercise-the-query-bar').replace('{title}', 'exercise-the-query-bar').replace('{ticket_lower}', 'eng-512').replace('{ticket}', 'ENG-512').replace('{id}', '7f2c91ab'); } },
        { k: 'worktrees', l: 'Make worktrees with', h: 'Treehouse keeps a pool ready; Git makes one each time.', t: 'seg', o: ['Treehouse, else Git', 'Treehouse', 'Git'], d: 'Treehouse, else Git' }
      ] },
      { title: 'Treehouse', adv: true, rows: [
        { k: 'thExe', l: 'Program', h: 'Where Treehouse is.', t: 'path', ph: 'treehouse, on PATH', d: '', off: [['worktrees', 'Git'], 'Not used with Git worktrees'] },
        { k: 'thRoot', l: 'Worktrees folder', h: 'Where the pools live.', t: 'path', ph: 'Inside the data folder', d: '', off: [['worktrees', 'Git'], 'Not used with Git worktrees'] }
      ] }
    ] },
    { id: 'cloud', group: 'Workspaces', title: 'Cloud sandboxes', about: 'Sandboxes that run tasks in the cloud. Each task gets its own.', sections: [
      { title: 'Workspace', rows: [
        { k: 'blWorkspace', l: 'Blaxel workspace', h: 'Your team shares one. Empty turns cloud sandboxes off.', t: 'text', d: '', v: 'acme', ph: 'Off' },
        { k: 'blAuth', l: 'Sign in with', h: 'How this computer signs in to the workspace.', t: 'seg', o: ['Blaxel CLI', 'API key'], d: 'Blaxel CLI', need: ['blWorkspace', 'Set a workspace first'] }
      ] },
      { title: 'API key', need: ['blWorkspace', 'Set a workspace first'], rows: [
        { k: 'blKey', l: 'Blaxel API key', h: 'Used when signing in with a key.', t: 'secret', show: ['blAuth', 'API key'] },
        { k: 'blCheck', l: 'Connection', h: 'Tests the sign-in.', t: 'action', b: 'Check', busy: 'Checking…', done: 'Signed in to acme · 9 sandboxes', st: 'Signed in to acme · 9 sandboxes', need: ['blWorkspace', 'Set a workspace first'] }
      ] },
      { title: 'New sandboxes', need: ['blWorkspace', 'Set a workspace first'], rows: [
        { k: 'image', l: 'Default image', h: 'Used when a location names none.', t: 'text', ph: 'tod’s image', d: '' }
      ] },
      { title: 'Commit author', need: ['blWorkspace', 'Set a workspace first'], note: 'What every commit made in a sandbox is authored as.', rows: [
        { k: 'gitName', l: 'Commit as', h: 'Author name on commits made in a sandbox.', t: 'text', d: '', v: 'Sam Rivera', ph: 'This computer’s Git name' },
        { k: 'gitEmail', l: 'Commit email', h: 'Author email on those commits.', t: 'text', d: '', v: 'sam@acme.com', ph: 'This computer’s Git email', re: '^$|^\\S+@\\S+$', msg: 'Enter an email address' }
      ] },
      { title: 'Replaced commands', need: ['blWorkspace', 'Set a workspace first'], note: 'An agent that runs the first is told to run the second. Only a sandbox made from a golden remade after this has them.', rows: [
        { k: 'redirects', l: 'Replaced commands', h: 'An agent that runs the first is told to run the second.', t: 'list', one: 'command', name: 'cmd', sum: ['use'], d: [], v: [{ cmd: 'db-query', use: '/usr/local/bin/db-query' }], f: [ { k: 'cmd', l: 'Command', t: 'text', ph: 'db-query' }, { k: 'use', l: 'Run instead', t: 'text', ph: '/usr/local/bin/db-query' } ] }
      ] },
      { title: 'Golden sandboxes', need: ['blWorkspace', 'Set a workspace first'], rows: [
        { k: 'golden', l: 'Golden sandboxes', h: 'New sandboxes are copies of their repository’s golden. Remake them to apply changes made here. It takes a few minutes.', t: 'action', b: 'Refresh', busy: 'Making acme/widget’s golden again…', done: 'Done: tod-golden-acme-widget-2. New sandboxes have the change.', st: '', log: 'Refreshed golden sandboxes' }
      ] },
      { title: 'When idle', note: 'An open connection keeps a sandbox awake and billed. Reconnecting takes under a second.', need: ['blWorkspace', 'Set a workspace first'], rows: [
        { k: 'parkTerm', l: 'Disconnect a terminal after', h: 'A running command keeps it open. 0 never disconnects.', t: 'int', d: 3, min: 0, max: 86400, u: 's' },
        { k: 'parkZed', l: 'Disconnect Zed after', h: '0 never disconnects.', t: 'int', d: 10, min: 0, max: 86400, u: 's' },
        { k: 'parkAgent', l: 'Disconnect an agent after', h: 'Counts from the end of its turn.', t: 'int', d: 3, min: 0, max: 86400, u: 's' }
      ] },
      { title: 'Machine and orchestrator', adv: true, need: ['blWorkspace', 'Set a workspace first'], rows: [
        { k: 'region', l: 'Region', h: 'Where sandboxes run: a Blaxel region.', t: 'text', ph: 'us-was-1', d: 'us-was-1' },
        { k: 'memory', l: 'Memory', h: 'For each new sandbox.', t: 'int', d: 4096, min: 1024, max: 32768, u: 'MB' },
        { k: 'owner', l: 'Owner label', h: 'Shows whose sandbox is whose in a shared workspace.', t: 'text', d: '', v: 'sam', ph: 'None' },
        { k: 'scheduler', l: 'Wake sandboxes with', h: 'What resumes a task that is waiting.', t: 'seg', o: ['Orchestrator', 'Blaxel'], d: 'Orchestrator' },
        { k: 'orch', l: 'Orchestrator', h: 'The sandbox that coordinates the others.', t: 'text', d: 'tod-orchestrator' },
        { k: 'orchVol', l: 'Orchestrator volume', h: 'Keeps its data if the sandbox is remade.', t: 'text', d: '', ph: 'None: its own disk' },
        { k: 'claudeVia', l: 'Give Claude its token by', h: 'The proxy keeps it out of the sandbox.', t: 'seg', o: ['Proxy', 'Environment'], d: 'Proxy' }
      ] }
    ] },
    { id: 'vms', group: 'Workspaces', title: 'Cloud VMs', about: 'The workspace’s sandboxes: how each is billed, and the task it belongs to. Looking wakes none.', sections: [
      { title: 'Golden sandboxes', note: '5 managed · refreshed 14:03:11 UTC · billing lags a few minutes', rows: [
        { k: 'vmGolden', l: 'tod-golden-acme-widget', h: 'Standby · created 2026-10-28 14:03 UTC. New sandboxes are copied from it.', t: 'vm' }
      ] },
      { title: 'Tasks’ sandboxes', rows: [
        { k: 'vmRun', l: 'tod-eng-512-exercise-the-query-bar-7f2c91', h: 'ENG-512: Exercise the query bar · Active (billed) · created 2026-11-02 09:12 UTC', t: 'vm', v: true, show: ['vmRun', true], ask: 'This task is running. Stop it and delete its sandbox? Its commits are pushed and its uncommitted changes are saved first.', go: 'Stop and delete' },
        { k: 'vmIdle', l: 'tod-eng-498-import-suppliers-03be4d', h: 'ENG-498: Import suppliers · Standby · created 2026-11-01 16:40 UTC', t: 'vm', v: true, show: ['vmIdle', true], ask: 'Its commits are pushed and its uncommitted changes are saved first, which may wake it. The task gets a new sandbox when it next has work.', go: 'Delete' }
      ] },
      { title: 'Orphans', rows: [
        { k: 'vmOrphan', l: 'node-4c1f', h: 'Standby · created 2026-09-30 11:05 UTC', t: 'vm', v: true, show: ['vmOrphan', true], ask: 'Delete node-4c1f at Blaxel? This cannot be undone. No task on this computer uses it.', go: 'Delete it' }
      ] },
      { title: 'Other sandboxes', rows: [
        { k: 'vmOther', l: 'tod-fix-login-a91c02', h: 'Active (billed) · created 2026-11-02 08:31 UTC. No task on this computer uses it. It may be a teammate’s.', t: 'vm' }
      ] }
    ] },
    { id: 'data', group: 'Workspaces', title: 'Databases and services', about: 'What agents in the cloud can reach through this computer. Nothing here is stored in a sandbox.', sections: [
      { title: 'Databases', note: 'Agents sign in with a short-lived AWS login.', rows: [
        { k: 'databases', l: 'Databases', h: '', dh: 'The databases an agent can ask for by name.', t: 'list', one: 'database', name: 'name', sum: ['host'], d: [], v: [{ name: 'prod', host: 'prod.abc.us-east-1.rds.amazonaws.com', port: 5432, user: 'readonly', db: 'app', region: 'us-east-1', profile: 'acme-prod', sport: 15432 }], f: [
          { k: 'name', l: 'Name', h: 'What an agent asks for.', t: 'text', ph: 'prod' }, { k: 'host', l: 'Host', t: 'text', ph: 'The server’s own name' }, { k: 'port', l: 'Port', t: 'int', d: 5432, min: 1, max: 65535 }, { k: 'user', l: 'User', t: 'text', ph: 'readonly' }, { k: 'db', l: 'Database', t: 'text', ph: 'app' }, { k: 'region', l: 'AWS region', t: 'text', ph: 'us-east-1' }, { k: 'profile', l: 'AWS profile', t: 'text', ph: 'Default' }, { k: 'sport', l: 'Port in the sandbox', t: 'int', d: 15432, min: 1024, max: 65535 }, { k: 'test', l: 'Connection', t: 'action', b: 'Test', busy: 'Signing in…', done: 'Connected', st: 'Not tested' } ] }
      ] },
      { title: 'Services', note: 'Read-only.', rows: [
        { k: 'services', l: 'Services', h: '', dh: 'Hatchet, Redis or a web API, read-only.', t: 'list', one: 'service', name: 'name', sum: ['kind', 'url'], d: [], v: [{ name: 'hatchet-prod', kind: 'Hatchet', url: 'https://hatchet.acme.com', tenant: '707d0855', token: true }], f: [
          { k: 'name', l: 'Name', t: 'text', ph: 'hatchet-prod' }, { k: 'kind', l: 'Kind', t: 'seg', o: ['Hatchet', 'Redis', 'Web API'], d: 'Hatchet' }, { k: 'url', l: 'Address', t: 'text', ph: 'https:// or rediss://' }, { k: 'tenant', l: 'Tenant', t: 'text', when: ['kind', 'Hatchet'] }, { k: 'user', l: 'User', t: 'text', ph: 'Default user', when: ['kind', 'Redis'] }, { k: 'dbn', l: 'Database number', t: 'int', d: 0, min: 0, max: 15, when: ['kind', 'Redis'] }, { k: 'allow', l: 'Paths agents may read', t: 'text', ph: '/api/v1/orgs/*', when: ['kind', 'Web API'] }, { k: 'header', l: 'Token header', t: 'text', ph: 'Authorization', when: ['kind', 'Web API'] }, { k: 'token', l: 'Token', t: 'secret' } ] }
      ] }
    ] },
    { id: 'env', group: 'Workspaces', title: 'Environment presets', about: 'Ready-made services to add to a task’s environment. The secret itself is entered on the task.', sections: [
      { rows: [
        { k: 'presets', l: 'Presets', h: '', dh: 'One for each service.', t: 'list', one: 'preset', name: 'label', sum: ['env', 'hosts'], d: [], v: [{ label: 'Linear', env: 'LINEAR_API_KEY', hosts: 'api.linear.app', auth: 'Header' , header: 'Authorization' }, { label: 'GitHub', env: 'GITHUB_TOKEN', hosts: 'api.github.com', auth: 'Bearer' }, { label: 'Sentry', env: 'SENTRY_AUTH_TOKEN', hosts: 'sentry.io', auth: 'Bearer' }], f: [
          { k: 'label', l: 'Service', t: 'text', ph: 'Sentry' }, { k: 'env', l: 'Variable', t: 'text', ph: 'SENTRY_AUTH_TOKEN', re: '^[A-Z_][A-Z0-9_]*$', msg: 'Capital letters, digits and _' }, { k: 'hosts', l: 'Hosts', h: 'The secret is sent only to these.', t: 'text', ph: 'sentry.io' }, { k: 'auth', l: 'Sent as', t: 'seg', o: ['Bearer', 'Header', 'Basic'], d: 'Bearer' }, { k: 'header', l: 'Header', t: 'text', ph: 'X-Api-Key', when: ['auth', 'Header'] }, { k: 'user', l: 'User name', t: 'text', when: ['auth', 'Basic'] }, { k: 'test', l: 'Test address', t: 'text', ph: 'https://sentry.io/api/0/' } ] }
      ] }
    ] },
    { id: 'workflows', group: 'Process', title: 'Workflows', flows: true },
    { id: 'reviews', group: 'Process', title: 'Reviews and requests', about: 'How work is judged, and what reaches you. Checks, skills and agents belong to each workflow step.', sections: [
      { title: 'Judging work', rows: [
        { k: 'independent', l: 'Judge each phase with a fresh agent', h: 'It can’t edit; it sends fixes back. Off: the agent that did the work decides.', t: 'switch', d: true },
        { k: 'roundLimit', l: 'Review rounds', h: 'Review-and-fix rounds before the run stops and asks you.', t: 'int', d: 2, min: 1, max: 50 },
        { k: 'minorRounds', l: 'Rounds that fix minor findings', h: 'After these, only major findings and blockers hold work up. 0 never holds for minor ones.', t: 'int', d: 2, min: 0, max: 50 },
        { k: 'quickFix', l: 'Quick fix turns', h: 'Tries a small agent gets at a failing check before a full fix.', t: 'int', d: 3, min: 1, max: 20 }
      ] },
      { title: 'Requests', rows: [
        { k: 'triage', l: 'Check requests before they reach you', h: 'A small agent answers what it can and writes a short brief for the rest.', t: 'switch', d: true }
      ] }
    ] },
    { id: 'prs', group: 'Process', title: 'Pull requests', about: 'What makes a pull request ready, and how long tod keeps working on it.', sections: [
      { title: 'Review bots', note: 'A pull request waits for each of these.', rows: [
        { k: 'bots', l: 'Review bots', h: '', dh: 'Who must review, and what to do if they stay silent.', t: 'list', one: 'bot', name: 'name', sum: ['score', 'silent'], d: [], v: [{ name: 'greptile', score: 4, ask: '@greptileai review', drafts: 'Find out', wait: 10, every: 30, asks: 3, silent: 'Go on without it', out: '' }], f: [
          { k: 'name', l: 'Bot', t: 'text', ph: 'greptile' }, { k: 'score', l: 'Lowest passing score', t: 'int', d: 4, min: 1, max: 5 }, { k: 'drafts', l: 'Reviews drafts', t: 'seg', o: ['Find out', 'Yes', 'No'], d: 'Find out' }, { k: 'ask', l: 'Ask for a review with', t: 'text', ph: 'The bot’s usual comment' }, { k: 'wait', l: 'Wait before asking', t: 'int', d: 10, min: 0, max: 1440, u: 'min' }, { k: 'every', l: 'Ask again after', t: 'int', d: 30, min: 1, max: 1440, u: 'min' }, { k: 'asks', l: 'Times to ask', t: 'int', d: 3, min: 1, max: 20 }, { k: 'silent', l: 'If it never answers', t: 'select', o: ['Go on without it', 'Use tod’s own review', 'Ask me'], d: 'Go on without it' }, { k: 'out', l: 'Out of reviews when it says', h: 'A pattern in its comment. tod stops waiting at once.', t: 'text', ph: 'Never' } ] }
      ] },
      { title: 'Limits', rows: [
        { k: 'prRounds', l: 'Feedback rounds', h: 'Rounds in a row before tod stops and asks you.', t: 'int', d: 4, min: 1, max: 50 },
        { k: 'threadRounds', l: 'Rounds on one thread', h: 'Before tod hands that thread to you.', t: 'int', d: 3, min: 1, max: 50 },
        { k: 'reruns', l: 'Reruns of a broken CI job', h: 'When the job was cancelled, timed out or lost its machine.', t: 'int', d: 2, min: 0, max: 10 }
      ] },
      { title: 'CI checks', rows: [
        { k: 'checkFixes', l: 'Commands that fix a check', h: 'tod runs the command and commits the result, with no agent.', t: 'list', one: 'check', name: 'check', sum: ['fix'], d: [], v: [{ check: 'prettier', fix: 'pnpm prettier --write .' }], f: [ { k: 'check', l: 'Check', h: 'As GitHub names it.', t: 'text', ph: 'prettier' }, { k: 'fix', l: 'Command', t: 'text', ph: 'pnpm prettier --write .' } ] },
        { k: 'skipQuick', l: 'Skip the quick fix for', h: 'Checks that go straight to a full fix.', t: 'text', d: '', ph: 'None', dv: 'Check names' }
      ] },
      { title: 'Shipping', rows: [
        { k: 'ships', l: 'How repositories ship', h: 'When a merged change counts as released. Others wait for a GitHub release.', t: 'list', one: 'repository', name: 'repo', sum: ['how'], d: [], v: [{ repo: 'acme/ui', how: 'Deploy' }, { repo: 'acme/docs', how: 'Merge' }], f: [ { k: 'repo', l: 'Repository', t: 'text', ph: 'owner/repo, owner/* or *', re: '^(\\*|[\\w.-]+/(\\*|[\\w.-]+))$', msg: 'Write owner/repo, owner/* or *' }, { k: 'how', l: 'Released by', t: 'seg', o: ['Release', 'Deploy', 'Merge'], d: 'Release' } ] }
      ] },
      { title: 'While waiting for a reviewer', adv: true, rows: [
        { k: 'dayStart', l: 'Working day starts', h: 'Reviewers’ first hour.', t: 'select', o: HOURS.slice(0, 24), d: '08:00' },
        { k: 'dayEnd', l: 'Working day ends', h: 'Reviewers’ last hour.', t: 'select', o: HOURS.slice(1), d: '19:00' },
        { k: 'weekdays', l: 'Weekdays only', h: 'Weekends count as off hours.', t: 'switch', d: true },
        { k: 'tz', l: 'Reviewers’ time zone', h: 'Whose working day it is.', t: 'select', o: ['This computer’s', 'UTC−8', 'UTC−5', 'UTC', 'UTC+1', 'UTC+5:30', 'UTC+9'], d: 'This computer’s' },
        { k: 'pollDay', l: 'Look again every', h: 'During the working day.', t: 'int', d: 5, min: 1, max: 1440, u: 'min' },
        { k: 'pollNight', l: 'Otherwise every', h: 'Outside the working day.', t: 'int', d: 240, min: 1, max: 1440, u: 'min' }
      ] }
    ] },
    { id: 'shepherding', group: 'Process', title: 'Shepherding', about: 'How tod gets stalled tasks moving, and what it clears before asking you.', sections: [
      { title: 'Shepherd', rows: [
        { k: 'shepMax', l: 'Tasks at once', h: 'Most tasks shepherded at the same time. Each one uses agents.', t: 'int', d: 3, min: 1, max: 12 },
        { k: 'shepCost', l: 'Set aside a task over', h: 'What it spent in the last day. It comes to you instead of running on.', t: 'int', d: 40, min: 1, max: 1000, u: 'dollars' },
        { k: 'shepFix', l: 'Fix tod when tod is the cause', h: 'An agent writes the fix, and a second one checks it.', t: 'switch', d: false, v: true },
        { k: 'shepRestart', l: 'Restart tod with the fixes', h: 'The shepherd pauses first, and carries on after.', t: 'seg', o: ['By itself', 'Ask me'], d: 'Ask me', need: ['shepFix', 'Turn on “Fix tod when tod is the cause” first'] }
      ] },
      { title: 'Blockers', rows: [
        { k: 'tryFirst', l: 'Let an agent try first', h: 'A blocker reaches you only if an agent can’t clear it.', t: 'switch', d: true }
      ] }
    ] },
    { id: 'improve', group: 'Process', title: 'Self-improvement', about: 'How tod turns lessons into changes to its own guidance.', sections: [
      { title: 'Process reviews', rows: [
        { k: 'reviewParent', l: 'Put reviews under', h: 'Each review makes a task here. Empty turns reviews off.', t: 'text', d: '', v: 'improve-tod', ph: 'Off', dv: 'A task' },
        { k: 'projectParent', l: 'Project lessons under', h: 'A separate place for lessons about a project’s own files.', t: 'text', d: '', ph: 'Same place', dv: 'A task', need: ['reviewParent', 'Reviews are off'] },
        { k: 'reviewEvery', l: 'Review every', h: 'Runs only when there are new lessons.', t: 'int', d: 24, min: 1, max: 8760, u: 'hours', need: ['reviewParent', 'Reviews are off'] },
        { k: 'maxPatterns', l: 'Patterns per review', h: 'The strongest ones are taken first.', t: 'int', d: 4, min: 1, max: 100, need: ['reviewParent', 'Reviews are off'] }
      ] },
      { title: 'Transcript analysis', rows: [
        { k: 'dailyBudget', l: 'Daily budget', h: 'Spent reading past sessions for waste. 0 turns it off.', t: 'int', d: 5, min: 0, max: 1000, u: 'US$' },
        { k: 'sample', l: 'Ordinary sessions read', h: 'A random share, for comparison.', t: 'int', d: 5, min: 0, max: 100, u: '%' },
        { k: 'outlier', l: 'Always read sessions costing', h: 'Above the usual cost for that kind of work.', t: 'int', d: 100, min: 1, max: 10000, u: '% more' }
      ] },
      { title: 'What counts as a pattern', adv: true, rows: [
        { k: 'minTasks', l: 'Seen in at least', h: 'A lesson repeated less often is left alone.', t: 'int', d: 3, min: 1, max: 1000, u: 'tasks' },
        { k: 'patWindow', l: 'Within', h: 'Older lessons don’t count.', t: 'int', d: 90, min: 1, max: 3650, u: 'days' },
        { k: 'patCost', l: 'Or costing at least', h: 'A costly problem counts even if it is rare.', t: 'int', d: 10000, min: 1, u: 'tokens' },
        { k: 'lookTasks', l: 'Repeated lookup: seen in', h: 'The same thing looked up again and again.', t: 'int', d: 3, min: 2, max: 1000, u: 'tasks' },
        { k: 'lookWindow', l: 'Repeated lookup: within', h: 'Older lookups don’t count.', t: 'int', d: 30, min: 1, max: 3650, u: 'days' },
        { k: 'attrib', l: 'Findings traced per session', h: 'How many findings one agent traces to a cause.', t: 'int', d: 10, min: 1, max: 1000 }
      ] },
      { title: 'Guidance size', adv: true, note: 'Keeps what agents must read from growing without limit.', rows: [
        { k: 'grow', l: 'Most growth per change', h: 'Compared with the guidance it changes.', t: 'int', d: 5, min: 0, max: 100, u: '%' },
        { k: 'maxRules', l: 'Most rules', h: 'Across all guidance.', t: 'int', d: 150, min: 1, max: 10000 },
        { k: 'gDesign', l: 'Design', h: 'Guidance a design agent reads.', t: 'int', d: 12000, min: 1, u: 'tokens' },
        { k: 'gActive', l: 'Implementation', h: 'Guidance an implementing agent reads.', t: 'int', d: 8000, min: 1, u: 'tokens' },
        { k: 'gReview', l: 'Review', h: 'Guidance a reviewer reads.', t: 'int', d: 16000, min: 1, u: 'tokens' },
        { k: 'gFix', l: 'Fix', h: 'Guidance a fixing agent reads.', t: 'int', d: 12000, min: 1, u: 'tokens' }
      ] },
      { title: 'Checking that a change helped', adv: true, rows: [
        { k: 'watchTasks', l: 'Compare over', h: 'Similar tasks before and after.', t: 'int', d: 10, min: 1, max: 1000, u: 'tasks' },
        { k: 'watchPct', l: 'Smallest difference that counts', h: 'Anything smaller is treated as noise.', t: 'int', d: 20, min: 1, max: 100, u: '%' },
        { k: 'followEvery', l: 'Check project guidance every', h: 'Looks for changes to a project’s own guidance.', t: 'int', d: 24, min: 1, max: 8760, u: 'hours' },
        { k: 'upEvery', l: 'Suggest sharing upstream every', h: 'Offers a project change that works to its source.', t: 'int', d: 30, min: 1, max: 3650, u: 'days' },
        { k: 'upPct', l: 'Only when it helped by', h: 'Smaller gains stay in the project.', t: 'int', d: 30, min: 1, max: 100, u: '%' },
        { k: 'replayImage', l: 'Replay image', h: 'Container that reruns a past case with a proposed change.', t: 'text', d: '', ph: 'tod’s image' },
        { k: 'replaySources', l: 'Replay checkouts', h: 'Local copies that hold the original commits.', t: 'list', one: 'checkout', name: 'repo', sum: ['path'], d: [], f: [ { k: 'repo', l: 'Repository', t: 'text', ph: 'owner/repo' }, { k: 'path', l: 'Folder', t: 'path', ph: '~/dev/repo' } ] }
      ] }
    ] },
    { id: 'privacy', group: 'Data', title: 'Data and privacy', about: 'What tod keeps on this computer, and what leaves it.', sections: [
      { title: 'Journeys', note: 'A record of what you, tod and agents did on each task, used to review problems.', rows: [
        { k: 'jRecord', l: 'Record journeys', h: 'Kept on this computer.', t: 'switch', d: true },
        { k: 'jCode', l: 'Relay code', h: 'Names who can read what you send. Ask them for it.', t: 'text', d: '', ph: 'todj1:…', dv: 'A relay code', re: '^$|^todj1:\\S+', msg: 'A relay code starts with todj1:', need: ['jRecord', 'Turn on Record journeys first'] },
        { k: 'jSend', l: 'Send journeys to development', h: 'Encrypted, but they leave this computer. On a work computer, check that your employer allows it.', t: 'switch', d: false, need: ['jCode', 'Add a relay code first'], warn: true },
        { k: 'jTrans', l: 'Include transcripts', h: 'These can hold code and data from your work.', t: 'switch', d: false, need: ['jSend', 'Turn on sending first'], warn: true },
        { k: 'jTest', l: 'Test sending', h: 'Sends a small bundle to the relay.', t: 'action', b: 'Send a test', busy: 'Sending…', done: 'Accepted by the relay', st: 'Not tested', need: ['jSend', 'Turn on sending first'], log: 'Sent a test journey' }
      ] },
      { title: 'Journey details', adv: true, rows: [
        { k: 'jCap', l: 'Journey storage', h: 'The oldest are removed first.', t: 'int', d: 1024, min: 1, u: 'MB' },
        { k: 'jMile', l: 'Milestones', h: 'Entering one of these phases closes a chapter of the journey.', t: 'multi', o: PHASES, d: ['Active', 'Verifying', 'Review', 'Approved', 'Done'] }
      ] },
      { title: 'Files', rows: [
        { k: 'dataRoot', l: 'Data folder', h: 'Tasks, settings and history. Chosen when tod starts.', t: 'info', v: '~/tod-data', b: 'Show in Finder' },
        { k: 'logDir', l: 'Log folder', h: 'Diagnostic logs.', t: 'info', v: '~/tod-data/logs', b: 'Show in Finder' },
        { k: 'logLevel', l: 'Log detail', h: 'More detail helps with a problem, and fills the space sooner.', t: 'select', o: ['Errors', 'Normal', 'Debug', 'Everything'], d: 'Normal' },
        { k: 'logMax', l: 'Log storage', h: 'The oldest are removed first.', t: 'int', d: 50, min: 1, max: 102400, u: 'MB' }
      ] }
    ] }
  ];
  /* IntegerField: the one control for whole-number entry. Type digits; Up/Down step by 1 (Shift: 10);
     Enter commits, Escape reverts; out-of-range or empty input says why and is not committed. */
  function IntegerField(p) {
    var w = Math.max(3, String(p.max != null ? p.max : p.value).length + 1);
    return '<span class="z-intw"><span class="z-int" data-key="' + esc(p.key) + '" data-value="' + p.value + '" data-min="' + (p.min != null ? p.min : '') + '" data-max="' + (p.max != null ? p.max : '') + '">' +
      '<input id="zw-int-' + esc(p.key) + '" class="z-int-in" inputmode="numeric" autocomplete="off" spellcheck="false" aria-label="' + esc(p.label || p.key) + '" value="' + p.value + '" style="width:' + w + 'ch">' +
      (p.unit ? '<span class="unit">' + esc(p.unit) + '</span>' : '') + '</span><span class="z-int-msg" role="status"></span></span>';
  }
  function bindIntegerFields(root, onCommit, onDone) {
    root.querySelectorAll('.z-int-in').forEach(function (inp) {
      if (inp._zb) return; inp._zb = true;
      var box = inp.parentNode, msg = box.nextSibling;
      var min = box.getAttribute('data-min') === '' ? null : +box.getAttribute('data-min'), max = box.getAttribute('data-max') === '' ? null : +box.getAttribute('data-max');
      var orig = function () { return box.getAttribute('data-value'); };
      function say(t) { msg.textContent = t || ''; box.classList.toggle('bad', !!t); }
      function clamp(n) { if (min != null) n = Math.max(min, n); if (max != null) n = Math.min(max, n); return n; }
      function commit() {
        var v = inp.value.trim();
        if (!/^-?\d+$/.test(v)) { say(v ? 'Whole numbers only' : 'Enter a number'); return false; }
        var n = parseInt(v, 10);
        if (min != null && n < min) { say('At least ' + min); return false; }
        if (max != null && n > max) { say('At most ' + max); return false; }
        say(''); inp.value = n;
        if (String(n) !== orig()) { box.setAttribute('data-value', n); onCommit && onCommit(box.getAttribute('data-key'), n); }
        return true;
      }
      inp.addEventListener('focus', function () { inp.select(); });
      inp.addEventListener('input', function () {
        var c = inp.selectionStart, v = inp.value, f = v.replace(min != null && min >= 0 ? /[^0-9]/g : /(?!^)-|[^0-9-]/g, '');
        if (f !== v) { inp.value = f; inp.setSelectionRange(Math.max(0, c - (v.length - f.length)), Math.max(0, c - (v.length - f.length))); }
        say('');
      });
      inp.addEventListener('keydown', function (e) {
        if (e.key === 'F1') return;
        e.stopPropagation();
        if (e.key === 'ArrowUp' || e.key === 'ArrowDown') { e.preventDefault(); inp.value = clamp((parseInt(inp.value, 10) || 0) + (e.key === 'ArrowUp' ? 1 : -1) * (e.shiftKey ? 10 : 1)); inp.select(); say(''); }
        else if (e.key === 'Enter') { e.preventDefault(); if (commit()) { inp.blur(); onDone && onDone(); } }
        else if (e.key === 'Escape') { e.preventDefault(); inp.value = orig(); say(''); inp.blur(); onDone && onDone(); }
      });
      inp.addEventListener('blur', function () { if (inp.value !== orig()) commit(); });
    });
  }
  /* slot title bar: the panel kind as an icon (named on hover), then the title of what it shows */
  var KIND = { shepherd: ['shepherd', 'Shepherd'], blockers: ['unblock', 'Resolve blockers'], collection: ['coll', 'Collection'], inspector: ['inspect', 'Inspector'], conversation: ['chat', 'Conversation'], keys: ['keyboard', 'Keys'], activity: ['history', 'Activity'], log: ['list', 'Log'], incidents: ['alert', 'Incidents'], empty: ['split', 'Empty slot'], settings: ['gear', 'Settings'], lifecycle: ['flow', 'Lifecycle'] };
  function slotKind(k) { var x = KIND[k]; if (k === 'keys' || k === 'settings' || k === 'lifecycle') return '<span class="zw-kind" role="img" aria-label="' + x[1] + '" title="' + x[1] + '">' + icon(x[0]) + '</span>';
    return '<button type="button" class="zw-kind" data-act="slotpanel" aria-label="' + x[1] + ': set panel" title="Set panel  ⌘P">' + icon(x[0]) + '</button>'; }
  function slotTitle(k, t) { return slotKind(k) + '<span class="t" title="' + esc(t) + '">' + esc(t) + '</span>'; }
  /* GraphView: the one component for every graph. It owns layout, edge routing, pan, zoom, minimap.
     nodes {id,label,sub?,kind?:'gate',col?,row?,here?}; edges {from,to,label?,back?}; without col/row it lays out in layers. */
  var GW = 160, GH = 52, GX = 250, GY = 170;
  function graphLayout(nodes, edges) {
    var at = {}, byRow = {}, depth = {};
    if (nodes.every(function (n) { return n.col != null && n.row != null; })) nodes.forEach(function (n) { at[n.id] = { x: n.col * GX, y: n.row * GY }; });
    else {
      nodes.forEach(function (n) { depth[n.id] = 0; });
      for (var i = 0; i < nodes.length; i++) edges.forEach(function (e) { if (!e.back && depth[e.to] < depth[e.from] + 1 && depth[e.from] + 1 < nodes.length) depth[e.to] = depth[e.from] + 1; });
      nodes.forEach(function (n) { var d = depth[n.id]; byRow[d] = byRow[d] || 0; at[n.id] = { x: d * GX, y: byRow[d]++ * (GH + 48) }; });
    }
    return at;
  }
  function graphRoute(e, edges, at) {
    var a = at[e.from], b = at[e.to], ax = a.x + GW / 2, ay = a.y + GH / 2, bx = b.x + GW / 2, by = b.y + GH / 2, dx = bx - ax, dy = by - ay;
    var pair = edges.some(function (o) { return o.from === e.to && o.to === e.from; }), o, sgn, mid, k;
    if (Math.abs(dy) < 1) {
      sgn = dx > 0 ? 1 : -1; o = pair ? -10 * sgn : 0;
      if (Object.keys(at).some(function (id) { var n = at[id]; return Math.abs(n.y - a.y) < 1 && (n.x - a.x) * sgn > 0 && (b.x - n.x) * sgn > 0; })) { /* something is in the way: arc over it */
        mid = a.y - 56; return { d: 'M' + ax + ' ' + a.y + 'C' + ax + ' ' + mid + ' ' + bx + ' ' + mid + ' ' + bx + ' ' + (b.y - 3), x: (ax + bx) / 2, y: a.y - 46, anchor: 'middle' };
      }
      return { d: 'M' + (ax + sgn * GW / 2) + ' ' + (ay + o) + 'L' + (bx - sgn * (GW / 2 + 3)) + ' ' + (by + o), x: (ax + bx) / 2, y: ay + o + (o > 0 ? 16 : -7), anchor: 'middle' };
    }
    sgn = dy > 0 ? 1 : -1;
    if (Math.abs(dx) < 1) {
      o = pair ? 12 * sgn : 0;
      return { d: 'M' + (ax + o) + ' ' + (ay + sgn * GH / 2) + 'L' + (bx + o) + ' ' + (by - sgn * (GH / 2 + 3)), x: ax + o + (o < 0 ? -8 : 8), y: (ay + by) / 2 + 4, anchor: o < 0 ? 'end' : 'start' };
    }
    if (Math.abs(dx) < GX + 1 && Math.abs(dy) < GY - 1) { /* neighbouring layer: leave and enter by the sides */
      k = dx > 0 ? 1 : -1; mid = (ax + bx) / 2;
      return { d: 'M' + (ax + k * GW / 2) + ' ' + ay + 'C' + mid + ' ' + ay + ' ' + mid + ' ' + by + ' ' + (bx - k * (GW / 2 + 3)) + ' ' + by, x: mid, y: (ay + by) / 2 + 4, anchor: 'middle' };
    }
    o = (dx > 0 ? 1 : -1) * GW / 4; var y1 = ay + sgn * GH / 2, y2 = by - sgn * (GH / 2 + 3); mid = (y1 + y2) / 2;
    return { d: 'M' + (ax + o) + ' ' + y1 + 'C' + (ax + o) + ' ' + mid + ' ' + bx + ' ' + mid + ' ' + bx + ' ' + y2, x: (ax + o + bx) / 2, y: mid + 4, anchor: 'middle' };
  }
  function GraphView(p) {
    var at = graphLayout(p.nodes, p.edges), act = p.act || '', xs = p.nodes.map(function (n) { return at[n.id].x; }), ys = p.nodes.map(function (n) { return at[n.id].y; });
    var x0 = Math.min.apply(0, xs) - 24, y0 = Math.min.apply(0, ys) - 24, x1 = Math.max.apply(0, xs) + GW + 24, y1 = Math.max.apply(0, ys) + GH + 24;
    var attr = function (id) { return ' data-gsel="' + esc(id) + '"' + (act ? ' data-act="' + act + '" data-arg="' + esc(id) + '"' : ''); };
    var routes = p.edges.map(function (e) { var r = graphRoute(e, p.edges, at); y0 = Math.min(y0, r.y - 20);
      var w = (e.label || '').length * 6.2, lx = r.anchor === 'start' ? r.x : r.anchor === 'end' ? r.x - w : r.x - w / 2; /* labels count towards the size too */
      x0 = Math.min(x0, lx - 12); x1 = Math.max(x1, lx + w + 12); return r; });
    var lines = p.edges.map(function (e, i) { var id = 'e' + i, c = (e.back ? ' back' : '') + (e.problem ? ' problem' : '') + (p.selected === id ? ' sel' : ''); return '<path class="z-gedge' + c + '" d="' + routes[i].d + '" marker-end="url(#z-garrow-' + esc(p.key) + ')"/><path class="z-ghit"' + attr(id) + ' d="' + routes[i].d + '"/>'; }).join('');
    var labels = p.edges.map(function (e, i) { var r = routes[i];
      if (e.edit) return '<foreignObject x="' + (r.x - 90) + '" y="' + (r.y - 17) + '" width="180" height="26"><input id="zw-lc-in" class="z-ginput" data-lcedit="edge" aria-label="Condition" value="' + esc(e.edit.val) + '" spellcheck="false"/></foreignObject>';
      return e.label || e.problem ? '<text class="z-glabel' + (p.selected === 'e' + i ? ' sel' : '') + '"' + attr('e' + i) + ' x="' + r.x + '" y="' + r.y + '" text-anchor="' + r.anchor + '">' + esc(e.label || '?') + '</text>' : ''; }).join('');
    var nodes = p.nodes.map(function (n) {
      var a = at[n.id];
      return '<g class="z-gnode' + (n.kind === 'gate' ? ' gate' : '') + (n.mark ? ' m-' + n.mark : '') + (n.problem ? ' m-problem' : '') + (p.selected === n.id || (p.preview && p.preview.to === n.id) ? ' sel' : '') + '"' + attr(n.id) + ' data-x="' + a.x + '" data-y="' + a.y + '"><rect x="' + a.x + '" y="' + a.y + '" width="' + GW + '" height="' + GH + '" rx="8"/>' + (n.edit ? '<foreignObject x="' + (a.x + 6) + '" y="' + (a.y + 8) + '" width="' + (GW - 12) + '" height="26"><input id="zw-lc-in" class="z-ginput" data-lcedit="node" aria-label="Step name" value="' + esc(n.edit.val) + '" spellcheck="false"/></foreignObject>' : '<text x="' + (a.x + 12) + '" y="' + (a.y + (n.sub ? 22 : 30)) + '">' + esc(n.label) + '</text>') + (n.problem ? '<text class="warn" x="' + (a.x + GW - 16) + '" y="' + (a.y + 18) + '">!</text><title>' + esc(n.problem) + '</title>' : '') + (n.sub ? '<text class="sub" x="' + (a.x + 12) + '" y="' + (a.y + 39) + '">' + esc(n.sub) + '</text>' : '') + (n.here ? '<path class="here" d="M' + (a.x + GW - 22) + ' ' + (a.y - 9) + 'h12v11l-6 6l-6-6z"/>' : '') + '</g>';
    }).join('');
    var extra = '';
    if (p.preview && at[p.preview.from] && at[p.preview.to]) { var pr = graphRoute({ from: p.preview.from, to: p.preview.to }, p.edges, at); extra += '<path class="z-gedge preview" d="' + pr.d + '" marker-end="url(#z-garrow-' + esc(p.key) + ')"/>'; }
    if (p.handle && at[p.selected]) extra += '<circle class="z-ghandle" cx="' + (at[p.selected].x + GW / 2) + '" cy="' + (at[p.selected].y + GH) + '" r="6" data-act="lcconnect" role="button" aria-label="Connect from this step"><title>Connect (C)</title></circle>';
    var tools = p.tools && p.tools.length ? '<div class="z-gtool" role="toolbar" aria-label="Edit the selection">' + p.tools.map(function (t) { return Button({ label: t.label, size: 'sm', variant: 'ghost', act: t.act, arg: t.arg, hint: t.key }); }).join('') + '</div>' : '';
    var mini = p.nodes.map(function (n) { var a = at[n.id]; return '<rect class="' + (p.selected === n.id ? 'sel' : '') + '" x="' + a.x + '" y="' + a.y + '" width="' + GW + '" height="' + GH + '" rx="10"/>'; }).join('');
    var b = function (g, o) { o.variant = 'ghost'; return Button(o).replace('<button', '<button data-gcmd="' + g + '"'); };
    return '<div class="z-graph" data-key="' + esc(p.key) + '" data-bounds="' + [x0, y0, x1, y1].join(' ') + '" data-selected="' + esc(p.selected || '') + '"' + (p.inline ? ' data-inline="1"' : '') + '>' +
      '<svg class="z-gsvg" role="group" aria-label="' + esc(p.label || 'Graph') + '"><defs><marker id="z-garrow-' + esc(p.key) + '" viewBox="0 0 8 8" refX="6" refY="4" markerWidth="8" markerHeight="8" markerUnits="userSpaceOnUse" orient="auto"><path d="M0 0L8 4L0 8z" class="z-garrow"/></marker></defs><g class="z-gworld">' + lines + extra + nodes + labels + '</g></svg>' + tools +
      '<svg class="z-gmini" aria-hidden="true" viewBox="' + [x0, y0, x1 - x0, y1 - y0].join(' ') + '">' + mini + '<rect class="view"/></svg>' +
      '<div class="z-gctl">' + b('out', { icon: 'minus', size: 'sm icon', title: 'Zoom out (−)' }) + b('reset', { label: '100%', size: 'sm', title: 'Actual size (0)' }) + b('in', { icon: 'plus', size: 'sm icon', title: 'Zoom in (+)' }) + b('fit', { label: 'Fit', size: 'sm', title: 'Fit the whole graph (F)' }) + '</div></div>';
  }
  /* views: an object the caller keeps, so pan and zoom survive re-rendering; one entry per graph key */
  function bindGraphViews(root, views, onSelect, onLink) {
    root.querySelectorAll('.z-graph').forEach(function (g) {
      var key = g.getAttribute('data-key'), B = g.getAttribute('data-bounds').split(' ').map(Number), sel = g.getAttribute('data-selected'), inline = g.hasAttribute('data-inline'), v = views[key];
      var svg = g.querySelector('.z-gsvg'), world = g.querySelector('.z-gworld'), mini = g.querySelector('.z-gmini'), box = mini.querySelector('.view'), pct = g.querySelector('[data-gcmd=reset]');
      var bw = B[2] - B[0], bh = B[3] - B[1], moved = false, drag = null, link = null;
      function size() { return { w: g.clientWidth || 1, h: g.clientHeight || 1 }; }
      function apply() {
        var z = size();
        /* some of the graph always stays in view */
        v.x = Math.min(z.w - 60 - B[0] * v.k, Math.max(60 - B[2] * v.k, v.x)); v.y = Math.min(z.h - 60 - B[1] * v.k, Math.max(60 - B[3] * v.k, v.y));
        world.setAttribute('transform', 'translate(' + v.x.toFixed(1) + ' ' + v.y.toFixed(1) + ') scale(' + v.k.toFixed(4) + ')');
        pct.textContent = Math.round(v.k * 100) + '%';
        var tl = g.querySelector('.z-gtool'), tg = tl && (g.querySelector('.z-gnode.sel') || g.querySelector('.z-glabel.sel') || g.querySelector('.z-gedge.sel'));
        if (tl && tg) { var bb = tg.getBBox(), tx = bb.x * v.k + v.x, ty = (bb.y + bb.height) * v.k + v.y + 8; tl.style.left = Math.max(4, Math.min(z.w - tl.offsetWidth - 4, tx)) + 'px'; tl.style.top = Math.max(4, Math.min(z.h - tl.offsetHeight - 4, ty)) + 'px'; }
        mini.style.display = !inline && (bw * v.k > z.w + 1 || bh * v.k > z.h + 1 || v.x + B[0] * v.k < -1 || v.y + B[1] * v.k < -1 || v.x + B[2] * v.k > z.w + 1 || v.y + B[3] * v.k > z.h + 1) ? '' : 'none';
        var l = Math.max(B[0], -v.x / v.k), t = Math.max(B[1], -v.y / v.k), rr = Math.min(B[2], (z.w - v.x) / v.k), bb = Math.min(B[3], (z.h - v.y) / v.k);
        box.setAttribute('x', l); box.setAttribute('y', t); box.setAttribute('width', Math.max(0, rr - l)); box.setAttribute('height', Math.max(0, bb - t));
      }
      function center(x, y) { var z = size(); v.x = z.w / 2 - x * v.k; v.y = z.h / 2 - y * v.k; }
      function zoom(k, px, py) { var z = size(); if (px == null) { px = z.w / 2; py = z.h / 2; } k = Math.max(0.2, Math.min(3, k)); v.x = px - (px - v.x) * k / v.k; v.y = py - (py - v.y) * k / v.k; v.k = k; apply(); }
      function fit(max) { var z = size(); v.k = Math.max(0.2, Math.min(max, z.w / bw, z.h / bh)); center((B[0] + B[2]) / 2, (B[1] + B[3]) / 2); }
      function reveal() {
        var n = g.querySelector('.z-gnode[data-gsel="' + sel + '"]'); if (!n) return;
        var z = size(), x = +n.getAttribute('data-x') * v.k + v.x, y = +n.getAttribute('data-y') * v.k + v.y, m = 32;
        if (x < m) v.x += m - x; else if (x + GW * v.k > z.w - m) v.x -= x + GW * v.k - z.w + m;
        if (y < m) v.y += m - y; else if (y + GH * v.k > z.h - m) v.y -= y + GH * v.k - z.h + m;
      }
      if (!v) { /* open readable: fit when that is at least actual size, else 100% from the graph's start, with the selection in view */
        v = views[key] = { x: 0, y: 0, k: 1, sel: sel }; fit(1);
        if (v.k < (inline ? 0 : 1)) { var fy = bh <= size().h; v.k = 1; v.x = -B[0]; v.y = fy ? (size().h - bh) / 2 - B[1] : -B[1]; reveal(); }
      } else if (inline && !v.touched) { v.sel = sel; fit(1); } else if (v.sel !== sel) { v.sel = sel; reveal(); }
      /* an edit that moves steps moves them smoothly: each slides from where it was (not with reduced motion) */
      var was = v.at || {}, now = {}, slid = false;
      g.querySelectorAll('.z-gnode').forEach(function (n) { var id = n.getAttribute('data-gsel'), x = +n.getAttribute('data-x'), y = +n.getAttribute('data-y'); now[id] = [x, y]; if (was[id] && (was[id][0] !== x || was[id][1] !== y) && n.animate && !(window.matchMedia && matchMedia('(prefers-reduced-motion: reduce)').matches)) { slid = true; n.animate([{ transform: 'translate(' + (was[id][0] - x) + 'px,' + (was[id][1] - y) + 'px)' }, { transform: 'none' }], { duration: 180, easing: 'ease-out' }); } });
      if (slid) g.querySelectorAll('.z-gedge,.z-glabel').forEach(function (n) { n.animate([{ opacity: 0.25 }, { opacity: 1 }], { duration: 180 }); });
      v.at = now;
      v.cmd = function (c) { v.touched = c !== 'fit'; if (c === 'in') zoom(v.k * 1.25); else if (c === 'out') zoom(v.k / 1.25); else if (c === 'reset') zoom(1); else if (c === 'fit') { fit(3); if (v.k > 1) { fit(1); } apply(); } };
      v.pan = function (dx, dy) { v.touched = true; v.x += dx; v.y += dy; apply(); };
      apply();
      if (window.ResizeObserver) new ResizeObserver(function () { if (!g.isConnected) return; if (inline && !v.touched) fit(1); apply(); }).observe(g);
      g.addEventListener('wheel', function (e) {
        if (inline && !e.ctrlKey && !e.metaKey) return; /* inside a page, scrolling scrolls the page */
        e.preventDefault(); var r = g.getBoundingClientRect(), u = e.deltaMode === 1 ? 16 : 1;
        v.touched = true; if (e.ctrlKey || e.metaKey) zoom(v.k * Math.exp(-Math.max(-50, Math.min(50, e.deltaY * u)) * 0.01), e.clientX - r.left, e.clientY - r.top);
        else v.pan(-(e.shiftKey && !e.deltaX ? e.deltaY : e.deltaX) * u, -(e.shiftKey && !e.deltaX ? 0 : e.deltaY) * u);
      }, { passive: false });
      /* drag from the selected step's handle to another step: a dashed line follows the pointer, the step under it is ringed, letting go connects (a press that never moves is the click that starts connecting by key) */
      function worldAt(e) { var m = world.getScreenCTM(); if (!m) return { x: 0, y: 0 }; var p = new DOMPoint(e.clientX, e.clientY).matrixTransform(m.inverse()); return { x: p.x, y: p.y }; }
      function overNode(e) { var t = document.elementFromPoint(e.clientX, e.clientY), n = t && t.closest && t.closest('.z-gnode'); return n && g.contains(n) ? n : null; }
      function endLink() { if (link && link.line) link.line.remove(); g.querySelectorAll('.z-gnode.drop').forEach(function (n) { n.classList.remove('drop'); }); g.classList.remove('linking'); link = null; }
      svg.addEventListener('pointerdown', function (e) {
        if (e.button > 1) return;
        var h = e.target.closest && e.target.closest('.z-ghandle');
        if (h && onLink) { var from = g.getAttribute('data-selected'), nd = g.querySelector('.z-gnode[data-gsel="' + from + '"]'); if (nd) { link = { from: from, x: e.clientX, y: e.clientY, sx: +nd.getAttribute('data-x') + GW / 2, sy: +nd.getAttribute('data-y') + GH, line: null, moved: false, over: null, pid: e.pointerId }; try { svg.setPointerCapture(e.pointerId); } catch (x) { /* pointer already gone */ } e.preventDefault(); return; } }
        moved = false; drag = { x: e.clientX, y: e.clientY, vx: v.x, vy: v.y };
      });
      svg.addEventListener('pointermove', function (e) {
        if (link) {
          if (!link.moved && Math.abs(e.clientX - link.x) + Math.abs(e.clientY - link.y) < 5) return;
          if (!link.moved) { link.moved = true; g.classList.add('linking'); link.line = document.createElementNS('http://www.w3.org/2000/svg', 'path'); link.line.setAttribute('class', 'z-gedge preview'); link.line.setAttribute('marker-end', 'url(#z-garrow-' + key + ')'); world.appendChild(link.line); }
          var w = worldAt(e), o = overNode(e); g.querySelectorAll('.z-gnode.drop').forEach(function (n) { n.classList.remove('drop'); });
          if (o) { o.classList.add('drop'); link.over = o.getAttribute('data-gsel'); w = { x: +o.getAttribute('data-x') + GW / 2, y: +o.getAttribute('data-y') }; } else link.over = null;
          link.line.setAttribute('d', 'M' + link.sx + ' ' + link.sy + 'L' + w.x + ' ' + w.y); return;
        }
        if (!drag) return; if (!(e.buttons & 5)) { drag = null; g.classList.remove('panning'); return; }
        var dx = e.clientX - drag.x, dy = e.clientY - drag.y; if (!moved && Math.abs(dx) + Math.abs(dy) < 5) return;
        if (!moved) { moved = v.touched = true; g.classList.add('panning'); try { svg.setPointerCapture(e.pointerId); } catch (x) { /* pointer already gone */ } }
        v.x = drag.vx + dx; v.y = drag.vy + dy; apply();
      });
      svg.addEventListener('pointerup', function () {
        if (link) { var l = link; endLink(); if (l.moved) { moved = true; onLink(l.from, l.over); } return; }
        drag = null; g.classList.remove('panning');
      });
      svg.addEventListener('pointercancel', function () { endLink(); drag = null; g.classList.remove('panning'); });
      g.addEventListener('click', function (e) {
        var c = e.target.closest('[data-gcmd]'), n = e.target.closest('[data-gsel]');
        if (c) v.cmd(c.getAttribute('data-gcmd'));
        else if (n && moved) e.stopPropagation(); /* the end of a drag is not a choice */
        else if (n && onSelect) onSelect(n.getAttribute('data-gsel'), key);
        moved = false;
      });
      function jump(e) { var m = mini.getScreenCTM(); if (!m) return; center((e.clientX - m.e) / m.a, (e.clientY - m.f) / m.d); apply(); }
      mini.addEventListener('pointerdown', function (e) { mini.setPointerCapture(e.pointerId); jump(e); });
      mini.addEventListener('pointermove', function (e) { if (e.buttons & 1) jump(e); });
    });
  }
  /* keys for the focused graph; true when handled. Arrows go to the nearest node that way. */
  function graphKey(e, p, views, select) {
    var v = views[p.key], k = e.key, D = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[k];
    if (!v || !v.cmd || e.metaKey || e.ctrlKey || e.altKey) return false;
    if (D && e.shiftKey) { v.pan(-D[0] * 80, -D[1] * 80); return true; }
    if (D) {
      var at = graphLayout(p.nodes, p.edges), edge = /^e\d+$/.test(p.selected || '') && p.edges[+p.selected.slice(1)], c = at[edge ? edge.from : p.selected], best = null, bs = 1e9;
      if (!c) { select(p.nodes[0].id); return true; }
      p.nodes.forEach(function (n) { var a = at[n.id], along = (a.x - c.x) * D[0] + (a.y - c.y) * D[1], off = Math.abs((a.x - c.x) * D[1]) + Math.abs((a.y - c.y) * D[0]); if (along > 0 && off <= along * 2 && along + off * 2 < bs) { bs = along + off * 2; best = n.id; } });
      if (best) select(best); return true;
    }
    var cmd = { '+': 'in', '=': 'in', '-': 'out', '_': 'out', '0': 'reset', f: 'fit', F: 'fit' }[k];
    if (cmd) v.cmd(cmd); return !!cmd;
  }
  function ConfigStrip(p) { return '<div class="z-strip">' + p.chips.map(function (c, i) { return chipHtml(c, i === p.sel, i); }).join('') + '<span class="add">' + Button({ icon: 'plus', variant: 'ghost', size: 'sm icon', title: 'Add criterion' }) + '</span></div>'; }
  /* a done task is its type icon filled with a check: one icon, not two (CON-VISUAL-02) */
  function isDoneTask(it) { return it.type === 'Task' && it.status === 'Done'; }
  function TypeIcon(it) { var lbl = isDoneTask(it) ? 'Task, done' : it.type; return '<span class="type' + (isDoneTask(it) ? ' done' : '') + '" role="img" aria-label="' + esc(lbl) + '" title="' + esc(lbl) + '">' + icon(isDoneTask(it) ? 'taskDone' : TYPE_ICON[it.type]) + '</span>'; }
  var CHAT = { seen: ['chat', 'Conversation'], working: ['chatWorking', 'Agent is replying'], permission: ['chatUnseen', 'Agent needs your permission'], unseen: ['chatUnseen', 'New reply you have not seen'] };
  function ChatIcon(state) { var c = CHAT[state]; return c ? '<span class="flag ' + state + '" role="img" aria-label="' + c[1] + '" title="' + c[1] + '">' + icon(c[0]) + '</span>' : ''; }
  /* the icon strip: the same in a collection row and in an inspector's title bar */
  /* rows keep empty slots so titles line up down the list; a title bar (compact) drops them */
  /* How an item is titled everywhere: its ticket id, if it has one, then its title. */
  function titleOf(it) { return (it.ticket ? it.ticket + ': ' : '') + it.title; }
  function RowIcons(it, chat, compact) {
    var st = isDoneTask(it) ? '' : StatusIcon({ status: it.status }), ch = ChatIcon(chat);
    return '<span class="icons">' + TypeIcon(it) + (st || !compact ? '<span class="slot">' + st + '</span>' : '') + (ch || !compact ? '<span class="slot">' + ch + '</span>' : '') + '</span>';
  }
  function CollectionRow(p) {
    var it = p.item;
    return '<div class="z-row' + (p.cur ? ' cur' : '') + (p.marked ? ' marked' : '') + '"' + (p.id ? ' data-act="row" data-arg="' + esc(it.id) + '"' : '') + ' style="padding-left:' + (8 + (p.depth || 0) * 16) + 'px">' +
      RowIcons(it, p.chat) +
      '<span class="ttl">' + esc(titleOf(it)) + '</span>' + (p.fields || []).map(function (f) { return '<span class="fld" style="width:' + (FIELD_W[f] || 80) + 'px">' + esc(fieldVal(it, f)) + '</span>'; }).join('') + '</div>';
  }
  var FIELD_W = { 'Status': 104, 'Phase': 84, 'Agent cost': 72, 'Type': 92, 'Tags': 130, 'ID': 150, 'Completed': 86 };
  function fieldVal(it, f) {
    if (f === 'Status') return it.status || '';
    if (f === 'Phase') return it.phase || '';
    if (f === 'Agent cost') return it.cost != null ? '$' + it.cost.toFixed(2) : '';
    if (f === 'Type') return it.type;
    if (f === 'Tags') return (it.tags || []).join(', ');
    if (f === 'ID') return it.id;
    if (f === 'Completed') return it.completed || '';
    return '';
  }
  function DecisionCard(p) {
    var d = p.decision;
    if (d.answer) return '<div class="z-card decision resolved"><div class="z-label">Decision · answered</div><div class="q">' + esc(d.q) + '</div><div class="z-sm">' + Badge({ label: d.answer, tone: 'success' }) + ' <span class="z-ter">by you · ' + esc(d.when || 'now') + '</span></div></div>';
    if (d.kind === 'draft') return '<div class="z-card decision"><div style="display:flex;align-items:center;gap:6px">' + StatusIcon({ status: 'Approval', tip: false }) + '<span class="z-label" style="color:var(--status-approval)">Draft is ready for you</span><span style="flex:1"></span><span class="z-ter z-sm">' + esc(d.age || '') + '</span></div><div class="q">' + esc(d.q) + '</div><div class="z-opts">' + Button({ label: 'Look it over', variant: 'primary', size: 'sm', hint: p.keys ? '1' : null, act: 'op-brief', arg: p.item }) + '</div></div>';
    return '<div class="z-card decision"><div style="display:flex;align-items:center;gap:6px">' + StatusIcon({ status: 'Needs decision', tip: false }) + '<span class="z-label" style="color:var(--status-input)">' + (d.kind === 'credential' ? 'Needs a credential' : 'Needs your decision') + '</span><span style="flex:1"></span><span class="z-ter z-sm">' + esc(d.age || '') + '</span></div>' +
      '<div class="q">' + esc(d.q) + '</div>' + (d.context ? '<div class="z-sec z-sm">' + esc(d.context) + '</div>' : '') +
      '<div class="z-opts">' + d.options.map(function (o, i) { return Button({ label: o, variant: i === 0 && p.primary !== false ? 'primary' : '', size: 'sm', hint: p.keys ? String(i + 1) : null, act: 'answer', arg: (p.item || '') + '|' + i }); }).join('') +
      (d.kind === 'credential' ? '' : Button({ label: 'Answer…', variant: 'ghost', size: 'sm', act: 'toast', arg: 'Free-text answer opens here' })) + '</div>' +
      '<div class="z-sm" style="display:flex;gap:12px">' + (d.evidence ? '<span class="z-link" data-act="toast" data-arg="Opens the evidence">' + icon('link') + ' ' + esc(d.evidence) + '</span>' : '') + '<span class="z-link" data-act="discuss" data-arg="' + esc(p.item || '') + '">Discuss with an agent</span>' + (BRIEFS[p.item] ? '<span class="z-link" data-act="op-brief" data-arg="' + esc(p.item) + '">Read the brief</span>' : '') + '</div></div>';
  }

  /* ---------- Shepherd and Resolve blockers: mock data (doc/redesign/supervision.md) ---------- */
  var STALLED = [
    { id: 'WORK-IMPORT', type: 'Task', title: 'Import parts from a spreadsheet', tags: ['Backend'], status: 'Working', phase: 'Implement', cost: 11.6, ticket: 'ENG-604', desc: 'Upload a spreadsheet, match the columns, and create the parts.', rel: {} },
    { id: 'WORK-RATE', type: 'Task', title: 'Limit requests to the public API', tags: ['Backend'], status: 'Working', phase: 'PR draft', cost: 24.9, ticket: 'ENG-598', desc: 'Each key may send 600 requests a minute. Over that, the API answers 429.', rel: {} },
    { id: 'WORK-DEDUPE', type: 'Task', title: 'Merge duplicate suppliers', tags: ['Backend'], status: 'Working', phase: 'Review', cost: 16.3, ticket: 'ENG-587', desc: 'Find suppliers that are the same company and merge their parts.', rel: {} },
    { id: 'WORK-CACHE', type: 'Task', title: 'Cache supplier lookups', tags: ['Backend'], status: 'Stalled', phase: 'PR draft', cost: 19.7, ticket: 'ENG-591', desc: 'Keep supplier answers for an hour instead of asking every time.', rel: {} },
    { id: 'WORK-AUDIT', type: 'Task', title: 'Record permission changes', tags: ['Backend'], status: 'Stalled', phase: 'Verify', cost: 8.8, ticket: 'ENG-610', desc: 'Who changed which permission, when, and from what to what.', rel: {} },
    { id: 'WORK-EMAIL', type: 'Task', title: 'Send notification emails in batches', tags: ['Backend'], status: 'Stalled', phase: 'Proposed', cost: 0, ticket: 'ENG-617', desc: 'One email an hour with everything that happened, instead of one each.', rel: {} },
    { id: 'WORK-STOCK', type: 'Task', title: 'Nightly stock snapshot', tags: ['Backend'], status: 'Blocked', phase: 'Implement', cost: 7.2, ticket: 'ENG-602', desc: 'Copy stock levels every night so reports can compare days.', rel: {} },
    { id: 'WORK-TOKEN', type: 'Task', title: 'Check webhooks on staging', tags: ['Backend'], status: 'Waiting', phase: 'Verify', cost: 5.1, ticket: 'ENG-613', desc: 'Send real webhooks to staging and check that each one arrives.', rel: {} }
  ];
  var REVIEWERS = ['Sam', 'Priya', 'Lee'], PRIORITIES = ['Low', 'Medium', 'High', 'Urgent'];
  /* what a draft must have before it is yours; anything short of it is agent work */
  function readiness(p) {
    return [
      [p.checks[0] === p.checks[1], 'Checks', p.checks[0] + ' of ' + p.checks[1] + ' pass'],
      [!p.threads, 'Review comments', p.threads ? p.threads + (p.threads === 1 ? ' comment' : ' comments') + ' still open' : 'None open'],
      [p.score[0] != null && p.score[0] >= p.score[2], 'Bot review score', p.score[0] == null ? 'Not scored yet' : p.score[0] + ' of ' + p.score[1] + ', needs ' + p.score[2]],
      [p.own === 'clean', 'tod’s own review', p.own === 'clean' ? 'Nothing left to fix' : p.own === 'open' ? 'Findings to fix' : 'Running on the latest commit'],
      [p.base, 'Up to date with main', p.base ? 'Yes' : 'Behind'],
      [!p.needs, 'Tasks it depends on', p.needs ? 'Waiting for ' + p.needs : 'All released']
    ];
  }
  function isReady(p) { return readiness(p).every(function (r) { return r[0]; }); }
  function opsSeed() {
    var n = Date.now(), m = function (x) { return n - x * 60000; };
    return { run: 'on', t0: m(134), hold: [], front: [], live: {}, cur: 'WORK-IMPORT', shut: { you: false, done: true }, spent: 41.2, moved: 9, tick: 0,
      pr: {
        'WORK-RATE': { n: 902, size: '186 lines in 5 files', checks: [13, 14], threads: 2, score: [3, 5, 4], own: 'clean', base: true, needs: null },
        'WORK-CACHE': { n: 897, size: '92 lines in 3 files', checks: [11, 14], threads: 1, score: [null, 5, 4], own: 'clean', base: false, needs: null },
        'WORK-LEDGER': { n: 881, size: '214 lines in 6 files', checks: [14, 14], threads: 0, score: [5, 5, 4], own: 'clean', base: true, needs: null },
        'WORK-RETRY': { n: 874, size: '58 lines in 2 files', checks: [14, 14], threads: 0, score: [null, 5, 4], own: 'clean', base: true, needs: null }
      },
      rec: {
        'WORK-IMPORT': { g: 'held', by: 1, why: 'The agent stopped when the provider’s usage ran out', now: 'Resumed it. Implementing step 4 of 6', since: m(6), log: [[m(6), 'Resumed the agent on the second provider'], [m(8), 'Found it stopped: usage ran out at 10:42'], [m(9), 'Picked up']],
          script: [['Implementing step 5 of 6'], ['Running the tests it just wrote'], ['Implementing step 6 of 6'], ['Moving on its own again']], end: { g: 'watch', now: 'Implementing on its own', next: 25 } },
        'WORK-RATE': { g: 'held', by: 1, why: 'Review comments arrived and no agent picked them up', now: 'Answering 2 review comments', since: m(3), log: [[m(3), 'Started the pull request agent on 2 comments'], [m(5), 'Found 2 comments open for 50 minutes'], [m(6), 'Picked up']],
          script: [['Fixed one comment, answering the other', { threads: 1 }], ['Pushed the fix. Running the checks again', { threads: 0, checks: [12, 14] }], ['Waiting for the review bot’s new score', { checks: [14, 14], score: [null, 5, 4] }], ['Score is 5 of 5. Checking it is ready for you', { score: [5, 5, 4] }]],
          end: { g: 'you', now: 'Draft is ready for you', live: { status: 'Approval', decision: { kind: 'draft', q: 'Ready for someone to review?', options: ['Mark ready', 'Send it back'], age: 'now' } } } },
        'WORK-DEDUPE': { g: 'held', by: 2, why: 'The review ended without a result', now: 'Reading why the review ended early', since: m(1), log: [[m(1), 'Reading the review session’s last messages'], [m(2), 'Picked up']],
          script: [['Started the review again'], ['Main reviewer done, risk reviewer still reading'], ['Both reviewers done: 1 finding, being fixed']], end: { g: 'watch', now: 'Fixing the finding, then one more review', next: 15 } },
        'WORK-CACHE': { g: 'queue', why: '3 checks failed and no agent is on it', since: m(64), log: [[m(64), 'Stalled: 3 checks failed']],
          script: [['Reading the 3 failed checks'], ['Bringing main in and fixing them', { base: true, checks: [13, 14] }], ['Checks pass. Answering the last comment', { checks: [14, 14], threads: 0 }]], end: { g: 'watch', now: 'Waiting for the review bot’s score', next: 20, live: { status: 'Waiting' } } },
        'WORK-AUDIT': { g: 'queue', why: 'The test run hung', since: m(42), log: [[m(42), 'Stalled: no output from the test run for 20 minutes']],
          script: [['Stopped the hung test run'], ['Started verification again, with a time limit'], ['3 of 5 requirements verified']], end: { g: 'watch', now: 'Verifying the last 2 requirements', next: 10 } },
        'WORK-EMAIL': { g: 'queue', why: 'Never started', since: m(185), log: [[m(185), 'Created']],
          script: [['Started it'], ['Writing its requirements']], end: { g: 'watch', now: 'Writing its requirements', next: 15 } },
        'WORK-RETRY': { g: 'watch', by: 2, why: 'Nobody had asked the review bot to look', now: 'The review bot is reading it', next: n + 18 * 60000, since: m(22), log: [[m(22), 'Asked the review bot to look'], [m(24), 'Picked up']] },
        'WORK-STOCK': { g: 'gap', by: 2, gap: 'g1', why: 'Its sandbox was lost when tod restarted', now: 'Waits for a fix to tod', since: m(51), log: [[m(51), 'Reported the cause: tod loses a sandbox on restart'], [m(58), 'Started it again, and it lost the sandbox again'], [m(63), 'Picked up']],
          script: [['tod is fixed. Started it in a new sandbox'], ['Implementing step 2 of 4']], end: { g: 'watch', now: 'Implementing on its own', next: 20, live: { status: 'Working' } } },
        'WORK-LEDGER': { g: 'you', by: 1, now: 'Draft is ready for you', since: m(180), log: [[m(180), 'Handed to you: the draft is ready'], [m(196), 'Brought main in. All 14 checks pass'], [m(240), 'Picked up']] },
        'WORK-WEBHOOK': { g: 'you', by: 2, now: 'Needs a decision', since: m(60), log: [[m(60), 'Handed to you: the same requirement failed twice'], [m(75), 'Ran verification again'], [m(88), 'Picked up']] },
        'WORK-PALETTE': { g: 'done', by: 1, now: 'Finished', since: m(100), log: [[m(100), 'Finished'], [m(131), 'Picked up']] }
      },
      gaps: [
        { id: 'g1', title: 'tod loses a sandbox when it restarts', st: 'try', at: 0, tasks: ['WORK-STOCK'], text: 'tod does not look for sandboxes it started before a restart.' },
        { id: 'g2', title: 'A hung test run is never noticed', st: 'wait', at: 0, tasks: ['WORK-AUDIT'], text: 'A run with no output should be stopped and tried again.' }
      ]
    };
  }
  var GAP_ST = { wait: ['waiting', 'Waiting for a new build'], 'try': ['working', 'Trying the fix on 1 task'], live: ['done', 'Fixed in tod 5b2c91e04'] };
  var GAP_WAITS = 'Nothing for you to do. Each new build of tod is tried on one of these tasks; once it gets past the problem, the rest go on.';

  /* briefs: what you need to decide, and nothing else. graph mark: changed | affected | same | fails */
  var BRIEFS = {
    'WORK-QUERY-PROTOTYPE': { short: 'Which cost to show', why: 'The cost column and the cost filter share one number. While a task runs there are two, and they disagree.', rec: 0, because: 'It is never wrong, and the estimate can be added later as its own column.',
      opts: [{ what: 'The column and the filter use the money already spent.', then: 'Always true. A running task can sit under your limit today and pass it tomorrow.' }, { what: 'They use the agent’s estimate for the finished task.', then: 'Shows expensive tasks early. The agent says 1 in 3 estimates was off by more than half.' }],
      cap: 'This task has spent $14.20 and is estimated at $31.00. A filter of “over $25” shows it or hides it, depending on your answer.',
      nodes: [['run', 'Run record', 'This task, today', 'same', 0, 1], ['spent', 'Cost to date', '$14.20', 'affected', 1, 0.6], ['est', 'Estimated total', '$31.00', 'affected', 1, 1.4], ['q', 'Agent cost > $25', 'Which one does it read?', 'fails', 2, 1]],
      edges: [['run', 'spent'], ['run', 'est'], ['spent', 'q', 'hidden'], ['est', 'q', 'shown']],
      obl: [['REQ-QUERY-01', 'The wording changes from “agent cost” to the one you pick.']],
      ev: ['41 finished tasks have both numbers (the agent’s count).', 'The estimate updates once per step, so it can be an hour old.'], also: ['Agents working and All tasks sort by this column, so their order changes too.'] },
    'WORK-WEBHOOK': { short: 'Redesign or try again', why: 'The same requirement failed verification twice, in the same way. Trying again is cheap but nothing has changed since.', rec: 0, because: 'Both failures have the same cause, and it is in the design: the order of two steps.',
      opts: [{ what: 'An agent changes the order of the two steps, then builds and checks it again.', then: 'About an hour. The other three requirements stay verified.' }, { what: 'Runs the same check a third time on the same code.', then: 'About 10 minutes. Helps only if the first two failures were chance.' }],
      cap: 'The retry is written to the log before the wait. When the process stops during the wait, the log shows a retry that never happened.',
      nodes: [['in', 'Webhook fails', '10:31:04', 'same', 0, 1], ['log', 'Write “retried”', '10:31:04', 'fails', 1, 1], ['wait', 'Wait 30 seconds', 'Process stops here', 'affected', 2, 1], ['send', 'Send again', 'Never runs', 'same', 3, 1]],
      edges: [['in', 'log'], ['log', 'wait'], ['wait', 'send']],
      obl: [['Requirement 3', 'The log shows exactly the retries that ran. Failed twice.']],
      ev: ['Both runs: 4 retries in the log, 3 requests received.', 'Requirements 1, 2 and 4 passed in both runs.'], also: ['Fix sync retries uses the same log. It is being built now and would get the new order.'] },
    'WORK-TOKEN': { short: 'Give it a credential', why: 'An agent tried first. It found the setting, but only you can see the secret’s value. Sent only to staging.example.com; the agent never sees it.',
      opts: [{ what: 'You type it here. It is stored for this task and never shown again.', then: 'The check runs at once.' }, { what: 'The agent is told, and goes on without it if it can.', then: 'A problem would show up in production first.' }, { what: 'You set it in the task’s environment: look again.', then: 'Waits here while it is still not set.' }],
      cap: 'Staging has no secret, so it refuses every webhook before the code being checked runs.',
      nodes: [['send', 'Test webhook', 'Signed', 'same', 0, 1], ['st', 'Staging', 'No secret set', 'fails', 1, 1], ['code', 'The new code', 'Never reached', 'same', 2, 1]], edges: [['send', 'st'], ['st', 'code', 'refused']],
      obl: [['Requirement 2', 'A signed webhook is accepted on staging.']], ev: ['8 of 8 test webhooks were answered 401.', 'Production has the secret; staging does not.'], also: [] },
    'WORK-LEDGER': { short: 'Look it over, then pick a reviewer', why: 'Exported totals now come from the same rounded numbers the ledger stores, so the two always match. Before, the export rounded once at the end and could be a cent off.',
      warn: [['report', 'Reports people already downloaded keep the old totals. One exported again can differ by a cent per line.']],
      nodes: [['ledger', 'Ledger table', 'Not changed', 'same', 0, 1], ['totals', 'Totals query', 'Changed', 'changed', 1, 0.6], ['round', 'Rounding', 'Changed', 'changed', 1, 1.4], ['export', 'Export file', 'Affected', 'affected', 2, 0.6], ['report', 'Monthly report', 'Affected', 'affected', 2, 1.4]],
      edges: [['ledger', 'totals'], ['round', 'totals'], ['totals', 'export'], ['totals', 'report']], start: 'totals',
      code: {
        totals: ['Adds up the rounded lines. It used to add the exact ones and round the sum.', 'src/export/totals.ts', 41, ['export async function totals(period: Period) {', '  const lines = await ledger.lines(period);', '-  const exact = sum(lines.map((l) => l.amount));', '-  return roundCents(exact);', '+  return sum(lines.map((l) => roundCents(l.amount)));', '}']],
        round: ['Halves now round to the even cent, as the ledger does.', 'src/money/round.ts', 12, ['export function roundCents(value: Decimal): Decimal {', '-  return value.toDecimalPlaces(2, HALF_UP);', '+  return value.toDecimalPlaces(2, HALF_EVEN);', '}']],
        export: ['Same code, new numbers: it prints what the totals query returns.', 'src/export/file.ts', 88, ['const t = await totals(period);', 'file.writeRow(["Total", format(t)]);']],
        report: ['Reads the totals query too, so its sums change in the same way.', 'src/reports/monthly.ts', 30, ['const total = await totals(month);', 'return render("monthly", { total, month });']],
        ledger: ['Not changed. Its amounts were already rounded one by one.', 'src/ledger/lines.ts', 19, ['return db.query(LINES_IN_PERIOD, [period.start, period.end]);']]
      } },
    'WORK-RATE': { short: 'Look it over, then pick a reviewer', why: 'Each API key may now send 600 requests a minute. The rest are answered with 429 and the number of seconds to wait.',
      warn: [['import', 'The nightly import sends about 900 requests a minute with one key. It does not wait on a 429, so it would fail.']],
      nodes: [['client', 'API clients', 'Affected', 'affected', 0, 0.6], ['import', 'Nightly import', 'Affected', 'affected', 0, 1.4], ['gate', 'Request limit', 'Changed', 'changed', 1, 1], ['count', 'Request counter', 'Changed', 'changed', 2, 0.6], ['api', 'API', 'Not changed', 'same', 2, 1.4]],
      edges: [['client', 'gate'], ['import', 'gate'], ['gate', 'count'], ['gate', 'api']], start: 'gate',
      code: {
        gate: ['Runs before every public request. Over the limit, the request stops here.', 'src/api/limit.ts', 9, ['export async function limit(req: Request, next: Next) {', '+  const used = await counter.add(req.apiKey);', '+  if (used > LIMIT_PER_MINUTE) {', '+    return tooMany({ retryAfter: counter.secondsLeft() });', '+  }', '  return next(req);', '}']],
        count: ['One counter per key and minute. It disappears by itself.', 'src/api/counter.ts', 14, ['async add(key: string): Promise<number> {', '+  const slot = `${key}:${minute()}`;', '+  return this.store.increment(slot, { expires: 60 });', '}']],
        import: ['Sends everything as fast as it can, and treats any answer but 200 as a failure.', 'jobs/import/send.ts', 52, ['const res = await api.post("/parts", batch);', 'if (res.status !== 200) throw new ImportFailed(res);']],
        client: ['Clients over the limit now get 429. None was near it last month, the agent says.', 'docs/api/errors.md', 23, ['429  Too many requests. Wait for the seconds in Retry-After.']],
        api: ['Not changed. It sees fewer requests.', 'src/api/routes.ts', 5, ['app.use("/v1", limit, routes);']]
      } }
  };

  /* ---------- fixture data (doc/redesign) ---------- */
  function seed() {
    return [
      { id: 'C-WORKBENCH', type: 'Component', title: 'Workbench', tags: ['Design'], desc: 'Collection panel, inspector and conversation panel in user-arranged slots.', rel: { 'Has part': ['C-QUERY', 'C-PALETTE', 'C-COLLECTION', 'C-CONVERSATION'] } },
      { id: 'C-QUERY', type: 'Component', title: 'Query bar', tags: ['Design', 'Keyboard-first'], desc: 'Compose criteria, sort, group and nest as chips in one strip.', rel: { 'Part of': ['C-WORKBENCH'], 'Owns': ['REQ-QUERY-01'], 'Exercised by': ['WORK-QUERY-PROTOTYPE'], 'Shares interaction with': ['C-PALETTE'] } },
      { id: 'C-PALETTE', type: 'Component', title: 'Command palette', tags: ['Design', 'Keyboard-first'], desc: 'Find items, collections and commands; act on the shown target.', rel: { 'Part of': ['C-WORKBENCH'], 'Shares interaction with': ['C-QUERY'] } },
      { id: 'C-COLLECTION', type: 'Component', title: 'Collection panel', tags: ['Design', 'Keyboard-first'], desc: 'Config widget above a collection pane; saved configs shared across slots.', rel: { 'Part of': ['C-WORKBENCH'], 'Owns': ['REQ-COLLECTION-01', 'REQ-COLLECTION-03'] } },
      { id: 'C-CONVERSATION', type: 'Component', title: 'Conversation panel', tags: ['Design'], desc: 'Talk to an agent about a visible target; structured results beside a short reply.', rel: { 'Part of': ['C-WORKBENCH'], 'Owns': ['REQ-CHAT-01'] } },
      { id: 'REQ-QUERY-01', type: 'Requirement', title: 'Compose and reuse a query', tags: ['Design'], desc: 'Combine text, type, tags, typed dates and numbers, and relationship criteria. A named config keeps query and arrangement.', rel: { 'Owned by': ['C-QUERY'], 'Exercised by': ['WORK-QUERY-PROTOTYPE'] } },
      { id: 'REQ-CHAT-01', type: 'Requirement', title: 'Converse and act in the same interface', tags: ['Design'], desc: 'A turn returns a short reply alongside structured decisions, tags, findings and changes.', rel: { 'Owned by': ['C-CONVERSATION'] } },
      { id: 'REQ-COLLECTION-01', type: 'Requirement', title: 'Edit a collection config', tags: ['Design', 'Keyboard-first'], desc: 'One collapsible config widget above the pane; the config name is the disclosure.', rel: { 'Owned by': ['C-COLLECTION'], 'Implemented by': ['WORK-CHIPS'] } },
      { id: 'REQ-COLLECTION-03', type: 'Requirement', title: 'Browse and act in the collection pane', tags: ['Design', 'Keyboard-first'], desc: 'Cursor and marks are distinct. Actions show their scope before they run.', rel: { 'Owned by': ['C-COLLECTION'], 'Verified by': ['WORK-KEYNAV'] } },
      { id: 'REQ-LIFECYCLE-02', type: 'Requirement', title: 'Define gates from typed values', tags: ['Lifecycle'], desc: 'Clauses like Required checks · status · equals · Passed, with All / Any / Not groups.', rel: {} },
      { id: 'CON-KEYBOARD-01', type: 'Constraint', title: 'Operate every component by keyboard', tags: ['Keyboard-first'], desc: 'Core operations work from the keyboard. Focus is always visible; closing a transient restores focus.', rel: { 'Applied by tag': ['Keyboard-first'] } },
      { id: 'WORK-QUERY-PROTOTYPE', type: 'Task', title: 'Exercise the query bar', tags: ['Design'], status: 'Needs decision', phase: 'Review', cost: 14.2, completed: null, ticket: 'ENG-512', desc: 'Runnable prototype with mock data for REQ-QUERY-01.', rel: { 'Exercises': ['REQ-QUERY-01', 'C-QUERY'] },
        decision: { q: 'Which cost should the query display?', context: 'Agent cost can be the spend so far or the estimate to finish. The query threshold uses whichever you pick.', options: ['Cost to date', 'Estimated total'], evidence: 'Cost fields in the run record', age: '18m' } },
      { id: 'WORK-KEYNAV', type: 'Task', title: 'Verify keyboard navigation', tags: ['Design', 'Keyboard-first'], status: 'Blocked', phase: 'Review', cost: 6.4, ticket: 'ENG-515', desc: 'Walk both prototype paths by keyboard only.', rel: { 'Verifies': ['REQ-COLLECTION-03'], 'Blocked by': ['WORK-CHIPS'] } },
      { id: 'WORK-CHIPS', type: 'Task', title: 'Inline chip editing', tags: ['Design'], status: 'Working', phase: 'Implement', cost: 22.8, ticket: 'ENG-509', desc: 'Edit criteria in place with caret-aware suggestions.', rel: { 'Implements': ['REQ-COLLECTION-01'], 'Blocks': ['WORK-KEYNAV'] } },
      { id: 'WORK-EXPORT', type: 'Task', title: 'Design export settings', tags: ['Design'], status: 'Done', phase: 'Released', cost: 9.1, completed: 'Nov 14', ticket: 'ENG-480', desc: 'Settings page for export formats; mentions export.', rel: {} },
      { id: 'WORK-SYNC', type: 'Task', title: 'Fix sync retries', tags: ['Backend'], status: 'Working', phase: 'Implement', cost: 31.5, ticket: 'ENG-433', desc: 'Retries double on reconnect.', rel: {} },
      { id: 'WORK-WEBHOOK', type: 'Task', title: 'Trace failed webhooks', tags: ['Backend'], status: 'Failed', phase: 'Verify', cost: 12.0, ticket: 'ENG-441', desc: 'Verification failed: 2 of 5 obligations.', rel: {},
        decision: { q: 'Verification failed twice on the same obligation. Send back to design or retry?', options: ['Send back to design', 'Retry verification'], evidence: 'Verdicts for obligation 3', age: '1h' } },
      { id: 'WORK-LEDGER', type: 'Task', title: 'Export totals match the ledger', tags: ['Backend'], status: 'Approval', phase: 'PR draft', cost: 18.3, ticket: 'ENG-412', desc: 'PR ready for human review.', rel: {},
        decision: { kind: 'draft', q: 'Ready for someone to review?', options: ['Mark ready', 'Send it back'], evidence: 'PR #881 · checks passing', age: '3h' } },
      { id: 'WORK-RETRY', type: 'Task', title: 'Review retry policy', tags: ['Design', 'Backend'], status: 'Waiting', phase: 'PR draft', cost: 4.2, ticket: 'ENG-470', desc: 'Waiting for the review bot.', rel: {} },
      { id: 'WORK-PALETTE', type: 'Task', title: 'Command palette ranking', tags: ['Design', 'Keyboard-first'], status: 'Done', phase: 'Released', cost: 26.7, completed: 'Nov 3', ticket: 'ENG-455', desc: 'Initials, ordered letters and frequency boost.', rel: { 'Implements': ['C-PALETTE'] } },
      { id: 'LESSON-7', type: 'Lesson', title: 'Ask cost questions with both numbers shown', tags: ['Design'], status: null, desc: 'From a conversation on WORK-QUERY-PROTOTYPE.', rel: { 'Evidence': ['WORK-QUERY-PROTOTYPE'] } }
    ].concat(STALLED.map(function (x) { return JSON.parse(JSON.stringify(x)); }));
  }
  var CONFIGS = {
    'Design work': [{ kind: 'filter', f: 'Tag', op: 'is', v: 'Design' }, { kind: 'show', fields: ['Phase', 'Agent cost'] }, { kind: 'sort', f: 'Name', dir: 'asc' }, { kind: 'group', f: 'Type' }],
    'Needs my decision': [{ kind: 'filter', f: 'Status', op: 'is', v: 'Needs decision, Approval, Failed' }, { kind: 'show', fields: ['Phase', 'Agent cost'] }, { kind: 'sort', f: 'Agent cost', dir: 'desc' }, { kind: 'group', f: 'Status' }],
    'Stalled': [{ kind: 'filter', f: 'Type', op: 'is', v: 'Task' }, { kind: 'filter', f: 'Status', op: 'is', v: 'Stalled' }, { kind: 'show', fields: ['Phase', 'Agent cost'] }, { kind: 'sort', f: 'Agent cost', dir: 'desc' }],
    'Agents working': [{ kind: 'filter', f: 'Status', op: 'is', v: 'Working' }, { kind: 'show', fields: ['Agent cost'] }, { kind: 'sort', f: 'Agent cost', dir: 'desc' }, { kind: 'group', f: 'Phase' }],
    'All tasks': [{ kind: 'filter', f: 'Type', op: 'is', v: 'Task' }, { kind: 'show', fields: ['Agent cost'] }, { kind: 'sort', f: 'Agent cost', dir: 'desc' }, { kind: 'group', f: 'Phase' }],
    'Component breakdown': [{ kind: 'filter', f: 'Tag', op: 'is', v: 'Design' }, { kind: 'show', fields: ['Phase', 'Agent cost'] }, { kind: 'sort', f: 'Agent cost', dir: 'desc' }, { kind: 'nest', f: 'Part of' }]
  };
  var SUGGEST = ['Tag is Design', 'Tag is Keyboard-first', 'Tag is Backend', 'Type is Task', 'Type is not Task', 'Type is Requirement', 'Status is Blocked', 'Status is Needs decision', 'Status is Stalled', 'Phase is Review', 'Agent cost > $10', 'Agent cost < $10', 'Text contains export', 'Completed is last month',
    'Group by Type', 'Group by Phase', 'Group by Status', 'Nest by Part of', 'Nest by Exercised by', 'Nest by Shares interaction with', 'Sort by Name', 'Sort by Agent cost descending', 'Show Phase, Agent cost', 'Show Tags, Agent cost, Phase', 'Show ID, Tags'];

  function parseChip(text) {
    var t = text.trim(), m;
    if ((m = /^(?:sort|order) by\s+(.+?)(\s+desc(?:ending)?|\s+asc(?:ending)?)?$/i.exec(t))) return { kind: 'sort', f: titleField(m[1]), dir: m[2] && /desc/i.test(m[2]) ? 'desc' : 'asc' };
    if ((m = /^group by\s+(.+)$/i.exec(t))) return { kind: 'group', f: titleField(m[1]) };
    if ((m = /^nest by\s+(.+)$/i.exec(t))) return { kind: 'nest', f: /^part of$/i.test(m[1].trim()) ? 'Part of' : m[1].trim().replace(/^./, function (c) { return c.toUpperCase(); }) };
    if ((m = /^(?:show|columns)\s+(.+)$/i.exec(t))) return { kind: 'show', fields: m[1].split(',').map(function (s) { return titleField(s.trim()); }).filter(Boolean) };
    if ((m = /^(tag|type|status|phase|text|agent cost|cost|completed)\s+(is not|is|contains|>|<|=)\s+(.+)$/i.exec(t))) return { kind: 'filter', f: titleField(m[1]), op: m[2].toLowerCase(), v: m[3] };
    return null;
  }
  function titleField(s) {
    var k = s.trim().toLowerCase();
    var map = { 'type': 'Type', 'item type': 'Type', 'phase': 'Phase', 'lifecycle phase': 'Phase', 'status': 'Status', 'name': 'Name', 'title': 'Name', 'cost': 'Agent cost', 'agent cost': 'Agent cost', 'tag': 'Tag', 'tags': 'Tags', 'text': 'Text', 'id': 'ID', 'completed': 'Completed', 'co': 'Agent cost', 'ph': 'Phase', 'st': 'Status', 'ty': 'Type' };
    return map[k] || s.trim().replace(/^./, function (c) { return c.toUpperCase(); });
  }
  function matches(it, c) {
    var v = String(c.v).toLowerCase();
    if (c.f === 'Tag') { var has = (it.tags || []).some(function (t) { return t.toLowerCase() === v; }); return c.op === 'is not' ? !has : has; }
    if (c.f === 'Type' || c.f === 'Status' || c.f === 'Phase') {
      var val = String((c.f === 'Type' ? it.type : c.f === 'Status' ? it.status : it.phase) || '').toLowerCase();
      var hit = v.split(',').map(function (s) { return s.trim(); }).indexOf(val) >= 0;
      return c.op === 'is not' ? !hit : hit;
    }
    if (c.f === 'Agent cost') { var n = parseFloat(v.replace(/[$\s]/g, '')); if (it.cost == null) return false; return c.op === '>' ? it.cost > n : c.op === '<' ? it.cost < n : it.cost === n; }
    if (c.f === 'Text') return (titleOf(it) + ' ' + it.desc).toLowerCase().indexOf(v) >= 0;
    if (c.f === 'Completed') return !!it.completed;
    return true;
  }

  /* fuzzy: ordered letters, word starts, initials */
  function fuzzy(q, s) {
    q = q.toLowerCase().trim(); if (!q) return { score: 1, hits: [] };
    var words = q.split(/\s+/), low = s.toLowerCase(), hits = [], score = 0, pos = 0;
    for (var w = 0; w < words.length; w++) {
      var word = words[w], last = -2;
      for (var i = 0; i < word.length; i++) {
        var ch = word[i], found = -1;
        for (var j = pos; j < low.length; j++) {
          if (low[j] !== ch) continue;
          var start = j === 0 || /[\s\-·_]/.test(low[j - 1]);
          if (i === 0 && !start) { var k = low.indexOf(' ' + ch, pos); if (k >= 0) { found = k + 1; break; } }
          found = j; break;
        }
        if (found < 0) return null;
        score += (found === last + 1 ? 3 : 1) + ((found === 0 || /[\s\-·_]/.test(low[found - 1])) ? 4 : 0);
        hits.push(found); last = found; pos = found + 1;
      }
    }
    return { score: score - s.length * 0.02, hits: hits };
  }
  function hl(s, hits) { if (!hits || !hits.length) return esc(s); var out = '', run = ''; for (var i = 0; i <= s.length; i++) { var on = i < s.length && hits.indexOf(i) >= 0; if (on) { run += s[i]; continue; } if (run) { out += '<span class="z-mark-match">' + esc(run) + '</span>'; run = ''; } if (i < s.length) out += esc(s[i]); } return out; }

  /* ---------- the window ---------- */
  function mountWindow(root, opts) {
    opts = opts || {};
    var S;
    var SET = { theme: opts.theme || document.documentElement.getAttribute('data-theme') || 'dark' };
    function applyTheme() { document.documentElement.setAttribute('data-theme', SET.theme); }
    function reset() {
      S = { setSel: 0,
        items: seed(), surface: opts.surface === 'settings' || opts.surface === 'lifecycle' ? 'settings' : 'view', page: opts.surface === 'lifecycle' ? 'flow' : 'appearance', sf: 0, focus: 's1', configName: 'Design work', chips: clone(CONFIGS['Design work']), configs: clone(CONFIGS),
        views: starterViews(), viewName: 'Workbench', tree: starterViews()['Workbench'], hist: [], pos: 0, base: null, histId: null, incGone: {}, report: null, log: { level: 'All', source: 'All', q: '', cur: null, seen: false }, float: null, pst: {}, bound: { collection: 's1', conversation: 's3' }, active: { collection: 's1', inspector: 's2', conversation: 's3' },
        cursor: 'WORK-QUERY-PROTOTYPE', marks: {}, anchor: null, collapsed: {}, stripOpen: false, chipSel: 0, chipEdit: null, sugI: 0,
        inspect: 'WORK-QUERY-PROTOTYPE', chatTarget: 'WORK-QUERY-PROTOTYPE', sel: {}, nav: {}, sessionsOpen: false, model: 0, draft: {},
        unseen: { 'WORK-WEBHOOK': true },
        runs: {},
        chats: {
          'WORK-CHIPS': [{ who: 'user', text: 'Split the chip parser from the renderer.' }, { who: 'working' }],
          'WORK-WEBHOOK': [{ who: 'user', text: 'Why did verification fail?' }, { who: 'agent', text: 'Obligation 3 failed twice: retries are logged before the backoff, so the trace shows a retry that never ran. I left the decision on the task.' }],
          'WORK-QUERY-PROTOTYPE': [{ who: 'user', text: 'Can the query filter by agent cost over $10?' }, { who: 'agent', text: 'Yes. One thing first:', decisionOf: 'WORK-QUERY-PROTOTYPE', changes: [{ kind: 'recorded', text: 'Added field Agent cost to the query schema' }] }] },
        shep: opsSeed(), blk: { cur: null, skip: [], done: [], node: {}, text: {}, who: {}, prio: {}, note: false, busy: null, writing: {}, agent: { 'WORK-TOKEN': { why: 'Verification is stopped: staging refuses every webhook. An agent may be able to fix that without you.', now: 'Looking for where the secret is set', log: [[Date.now() - 120000, 'Looking for where the secret is set'], [Date.now() - 180000, 'Found that staging has no secret']], script: ['Found the setting. Checking whether it may fill it in', 'Only you can see the secret. Handing it over', 'Writing the brief'], end: { status: 'Needs decision', decision: { kind: 'credential', q: 'The agent needs WEBHOOK_SECRET', options: ['Enter the value', 'I can’t provide it', 'Retry'], age: 'now', evidence: '8 refused webhooks' } } } } },
        palette: null, menu: null, help: false, toasts: [], usage: {}, lcSel: 'review', saved: false
      };
    }
    function clone(o) { return JSON.parse(JSON.stringify(o)); }
    reset();

    /* ---------- slots and views (doc/ui/shell-redesign.md) ----------
       A view is a tree: {id, panel} is a slot, {axis, ratio, a, b} a split. A null panel is an empty slot. */
    function starterViews() {
      var sl = function (id, kind, config) { var p = kind ? { kind: kind } : null; if (config) p.config = config; return { id: id, panel: p }; }, sp = function (axis, ratio, a, b) { return { axis: axis, ratio: ratio, a: a, b: b }; };
      return {
        'Workbench': sp('h', 0.385, sl('s1', 'collection', 'Design work'), sp('h', 0.5, sl('s2', 'inspector'), sl('s3', 'conversation'))),
        'Agent watch': sp('h', 0.5, sp('v', 0.5, sl('w1', 'collection', 'Agents working'), sl('w2', 'collection', 'Needs my decision')), sl('w3', 'conversation'))
      };
    }
    function leaves(n) { return n.axis ? leaves(n.a).concat(leaves(n.b)) : [n]; }
    function slotOf(id) { if (S.float && id === 'float') return S.float; if (S.logWin && id === 'logwin') return S.logWin; return leaves(S.tree).filter(function (x) { return x.id === id; })[0] || null; }
    function kindOf(id) { var s = slotOf(id); return s ? (s.panel ? s.panel.kind : 'empty') : null; }
    function allSlots() { return leaves(S.tree).concat(S.float ? [S.float] : [], S.logWin ? [S.logWin] : []); }
    function hasKeys() { return leaves(S.tree).some(function (x) { return x.panel && x.panel.kind === 'keys'; }); }
    /* each collection and conversation slot keeps its own cursor, marks, draft target…; the bound one's live on S */
    var OWN = { collection: ['configName', 'chips', 'cursor', 'marks', 'anchor', 'collapsed', 'stripOpen', 'stripFocus', 'chipSel', 'chipEdit', 'sugI'], conversation: ['chatTarget', 'sessionsOpen'] };
    function stash(kind) { var o = {}; OWN[kind].forEach(function (k) { o[k] = S[k]; }); return o; }
    function bind(id) {
      var s = slotOf(id), kind = s && s.panel && s.panel.kind; if (!OWN[kind]) return;
      var was = S.bound[kind];
      if (was !== id) {
        if (was) S.pst[was] = stash(kind);
        S.bound[kind] = id;
        if (S.pst[id]) Object.assign(S, S.pst[id]);
        else if (kind === 'conversation') Object.assign(S, { chatTarget: want(s) || S.inspect, sessionsOpen: false });
        else {
          Object.assign(S, { configName: s.panel.config || null, chips: clone(S.configs[s.panel.config] || []), cursor: S.inspect, marks: {}, anchor: null, collapsed: {}, stripOpen: !s.panel.config, stripFocus: false, chipSel: 0, chipEdit: null, sugI: 0 });
          var rows = visibleRows(); if (!rows.some(function (r) { return r.id === S.cursor; })) { var f = rows.filter(function (r) { return r.kind === 'item'; })[0]; S.cursor = f ? f.id : ''; }
        }
      }
      if (kind === 'collection') { if (S.configName && S.configs[S.configName] && !S.chipEdit) S.chips = clone(S.configs[S.configName]); s.panel.config = S.configName; }
    }
    function bindActive() { ['collection', 'conversation'].forEach(function (k) { if (kindOf(S.active[k]) !== k) { var f = allSlots().filter(function (x) { return x.panel && x.panel.kind === k; })[0]; S.active[k] = f ? f.id : null; } if (S.active[k]) bind(S.active[k]); }); }
    function forget(id) { delete S.pst[id]; delete S.sel[id]; delete S.nav[id]; Object.keys(S.bound).forEach(function (k) { if (S.bound[k] === id) S.bound[k] = null; }); }
    function setFocus(id) {
      if (!slotOf(id)) return;
      if (S.float && id !== 'float') { forget('float'); S.float = null; bindActive(); } /* a peek closes when focus leaves it (visual-language.md: peek, then dock) */ if (S.focus !== id) { S.chipEdit = null; if (kindOf(S.focus) !== 'keys') S.prev = S.focus; }
      S.focus = id; var k = kindOf(id); if (k !== 'empty') S.active[k] = id; bind(id);
    }
    function focusView() { if (!slotOf(S.focus)) S.focus = leaves(S.tree)[0].id; setFocus(S.focus); }
    /* go to the slot that shows this kind of panel; with none in the view, it opens as a floating panel */
    function goKind(kind) {
      S.surface = 'view'; if (kindOf(S.focus) === kind) { setFocus(S.focus); return; }
      var id = kindOf(S.active[kind]) === kind ? S.active[kind] : (leaves(S.tree).filter(function (x) { return x.panel && x.panel.kind === kind; })[0] || {}).id;
      if (!id) { forget('float'); S.float = { id: 'float', panel: { kind: kind }, from: S.focus === 'float' ? S.float.from : S.focus }; id = 'float'; }
      setFocus(id);
    }
    /* a status-bar count: a peek over the slots, anchored above the bar (status-bar.md). The same count closes it;
       a slot that already shows it is focused instead. */
    function peek(kind, trigger, config) {
      S.surface = 'view'; if (S.float && S.float.trigger === trigger) { closeFloat(); return; }
      var shown = leaves(S.tree).filter(function (x) { return x.panel && x.panel.kind === kind && (!config || x.panel.config === config); })[0];
      if (shown) { setFocus(shown.id); return; }
      var from = S.focus === 'float' && S.float ? S.float.from : S.focus; forget('float');
      S.float = { id: 'float', panel: config ? { kind: kind, config: config } : { kind: kind }, from: from, trigger: trigger, at: 'status' }; setFocus('float');
      if (kind === 'collection') { S.configName = config; S.chips = clone(S.configs[config]); S.chipEdit = null; S.marks = {}; var r = visibleRows().filter(function (x) { return x.kind === 'item'; })[0]; if (r) S.cursor = r.id; }
      if (kind === 'blockers') blkGo(blkCur(slotOf('float')));
    }
    /* the log's own window (REQ-LOG-01): moved and resized on its own, it stays while the slots are used. A slot that shows the log is focused instead. */
    function openLog() {
      S.surface = 'view'; var shown = leaves(S.tree).filter(function (x) { return x.panel && x.panel.kind === 'log'; })[0];
      if (shown) { setFocus(shown.id); return; }
      if (!S.logWin) { S.logWin = { id: 'logwin', panel: { kind: 'log' }, from: S.focus, x: 80, y: 90, w: 720, h: 420 }; S.log.level = S.log.seen ? 'All' : 'Warnings'; }
      S.log.seen = true; setFocus('logwin');
    }
    function closeLog() { var w = S.logWin; if (!w) return; forget('logwin'); S.logWin = null; if (S.active.log === 'logwin') S.active.log = null; if (S.focus === 'logwin') setFocus(slotOf(w.from) ? w.from : leaves(S.tree)[0].id); }
    function renderLogWin() {
      var w = S.logWin; if (!w) return '';
      return '<div class="zw-win" style="left:' + w.x + 'px;top:' + w.y + 'px;width:' + w.w + 'px;height:' + w.h + 'px"><div class="zw-win-bar"><span class="t">Log</span>' + Button({ icon: 'x', variant: 'ghost', size: 'sm icon', act: 'logclose', title: 'Close' }) + '</div>' + renderLog(w) + '</div>';
    }
    function dockedTrigger(kind, config) { return leaves(S.tree).some(function (x) { return x.panel && x.panel.kind === kind && (!config || x.panel.config === config); }); }
    /* dock a peek: the same panel, its state kept, into the next empty slot beside the one it came from, else a new one to its right */
    function dockFloat() {
      var f = S.float; if (!f) return;
      var ls = leaves(S.tree), from = slotOf(f.from) ? f.from : ls[0].id, i = ls.map(function (x) { return x.id; }).indexOf(from);
      var empty = ls.slice(i + 1).concat(ls.slice(0, i)).filter(function (x) { return !x.panel; })[0], id = empty ? empty.id : 'n' + nextSlot++, panel = clone(f.panel);
      if (panel.kind === 'inspector' && !panel.follow) panel.follow = { item: shownIn(f) }; /* a floating inspector docks pinned to its item */
      if (panel.kind === 'collection' && S.bound.collection === 'float' && S.configName) panel.config = S.configName;
      if (empty) forget(id);
      ['pst', 'sel', 'nav'].forEach(function (m) { if (S[m].float !== undefined) { S[m][id] = S[m].float; delete S[m].float; } });
      Object.keys(S.bound).forEach(function (k) { if (S.bound[k] === 'float') S.bound[k] = id; });
      Object.keys(S.active).forEach(function (k) { if (S.active[k] === 'float') S.active[k] = id; });
      S.tree = empty ? mapSlot(S.tree, id, function () { return { id: id, panel: panel }; }) : mapSlot(S.tree, from, function (n) { return { axis: 'h', ratio: 0.5, a: n, b: { id: id, panel: panel } }; });
      S.float = null; hint = 'Docked ' + (panel.config || KIND[panel.kind][1]) + ' in a slot'; S.focus = id; setFocus(id);
    }
    function closeFloat() { var f = S.float; if (!f) return; forget('float'); S.float = null; bindActive(); setFocus(slotOf(f.from) ? f.from : leaves(S.tree)[0].id); }
    function iid() { var s = slotOf(S.focus); return s && s.panel && s.panel.kind === 'inspector' ? shownIn(s) : S.inspect; }
    /* ---------- what a panel follows (doc/ui/shell-redesign.md) ----------
       An inspector or conversation shows one item. panel.follow says where it comes from: nothing = the last item
       selected in any panel, {slot} = the last one selected in that slot, {item} = always that one.
       S.sel is the last item selected in each slot. S.nav is a link opened inside an inspector that follows a slot. */
    var FOLLOWS = { inspector: 1, conversation: 1 }, SOURCES = { collection: 1, shepherd: 1, blockers: 1, inspector: 1 };
    function selOf(id) {
      var s = slotOf(id), k = kindOf(id); if (k === 'inspector') return shownIn(s); if (S.sel[id]) return S.sel[id];
      var c = k === 'shepherd' ? S.shep.cur : k === 'blockers' ? S.blk.cur : k === 'collection' ? (S.bound.collection === id ? S : S.pst[id] || {}).cursor : null; return c && (byId(c) || c.indexOf('fix:') === 0) ? c : null;
    }
    function want(s) { var f = s.panel.follow; return !f ? S.inspect : f.item || selOf(f.slot); }
    function shownIn(s) { var n = S.nav[s.id], w = want(s); return n && n.w === w ? n.id : w; }
    function chatSt(id) { return S.bound.conversation === id ? S : S.pst[id] || (S.pst[id] = { chatTarget: S.inspect, sessionsOpen: false }); }
    /* an unsent message is kept with its conversation (S.draft) */
    function syncChats() { allSlots().forEach(function (s) { if (kindOf(s.id) !== 'conversation') return; var st = chatSt(s.id), w = want(s); if (w) st.chatTarget = w; }); }
    function select(id, from) {
      S.inspect = id; if (from) S.sel[from] = id;
      allSlots().forEach(function (s) { if (s.panel && s.panel.follow && s.panel.follow.slot === from) delete S.nav[s.id]; }); syncChats();
    }
    /* Navigate to (visual-language.md): every view with a collection panel that lists the item, this one first */
    function navigateMenu(slot) {
      var id = shownIn(slotOf(slot)), it = byId(id); if (!it) return;
      var places = [];
      Object.keys(S.views).sort(function (a, b) { return (b === S.viewName) - (a === S.viewName); }).forEach(function (v) {
        var seen = {};
        leaves(v === S.viewName ? S.tree : S.views[v]).forEach(function (x) {
          if (!x.panel || x.panel.kind !== 'collection') return; var c = x.panel.config; if (!c || seen[c]) return; seen[c] = 1;
          if (!(S.configs[c] || []).every(function (f) { return f.kind !== 'filter' || matches(it, f); })) return;
          places.push({ l: v + (v === S.viewName ? ' (this view)' : '') + ' · ' + c, run: function () { closeFloat(); openView(v); S.cursor = id; setFocus(x.id); select(id, x.id); } });
        });
      });
      openPick('[data-act="navto"][data-arg="' + slot + '"]', places.length ? places : [{ l: 'Not in any view’s collections', run: function () {} }], 0, 'Navigate to');
    }
    function ofKind(kind) { return kindOf(S.focus) === kind ? S.focus : (allSlots().filter(function (s) { return kindOf(s.id) === kind; })[0] || {}).id; }
    function openFloat(kind) { forget('float'); S.float = { id: 'float', panel: { kind: kind }, from: S.focus === 'float' ? S.float.from : S.focus }; setFocus('float'); }
    /* Enter on an item: something must show it */
    function showItem(id) { if (!allSlots().some(function (s) { return kindOf(s.id) === 'inspector' && shownIn(s) === id; })) openFloat('inspector'); }
    /* a link inside a panel. An inspector opens it in place; one kept on its item leaves it to another inspector */
    function openLink(id, from) {
      var s = slotOf(from), f = s && kindOf(from) === 'inspector' && s.panel.follow;
      if (f && f.slot) { S.nav[from] = { id: id, w: want(s) }; S.inspect = id; syncChats(); } else { select(id, from); if (f) showItem(id); }
    }
    function panelName(id) {
      var n = function (s) { return s.panel.kind === 'collection' ? s.panel.config || '<unsaved>' : KIND[s.panel.kind][1]; }, s = slotOf(id); if (!s || !s.panel) return '';
      var l = leaves(S.tree).filter(function (x) { return x.panel && n(x) === n(s); }); return n(s) + (l.length > 1 ? ' ' + (l.indexOf(s) + 1) : '');
    }
    function loops(from, id, tree) { for (var n = 0, x = from; x && n < 50; n++) { if (x === id) return true; var s = leaves(tree).filter(function (y) { return y.id === x; })[0]; x = s && s.panel && s.panel.follow && s.panel.follow.slot; } return false; }
    function sources(id) { return leaves(S.tree).filter(function (s) { return s.panel && SOURCES[s.panel.kind] && !loops(s.id, id, S.tree); }); }
    function setFollow(s, f) {
      var now = shownIn(s); hint = f ? (f.item ? 'Pinned ' + KIND[s.panel.kind][1] + ' to ' + titleOf(byId(f.item)) : KIND[s.panel.kind][1] + ' follows ' + panelName(f.slot)) : KIND[s.panel.kind][1] + ' follows any panel';
      if (f) s.panel.follow = f; else delete s.panel.follow; delete S.nav[s.id]; if (f && f.slot && now && !selOf(f.slot)) S.sel[f.slot] = null; syncChats();
    }
    function followMenu(id) {
      var s = slotOf(id), f = s.panel.follow, shown = kindOf(id) === 'conversation' ? chatSt(id).chatTarget : shownIn(s), it = byId(shown);
      var l = [{ l: 'Any panel', sub: 'Last selected', on: !f, run: function () { setFollow(s, null); } }].concat(sources(id).map(function (x) { return { l: panelName(x.id), icon: KIND[x.panel.kind][0], slot: x.id, on: !!f && f.slot === x.id, run: function () { setFollow(s, { slot: x.id }); } }; }));
      if (it) l.push({ l: 'Only this ' + (it.type || 'item').toLowerCase(), sub: 'Pin', sep: true, on: !!f && f.item === shown, run: function () { setFollow(s, { item: shown }); } });
      openPick('[data-slot="' + id + '"] [data-act="follow"]', l, l.findIndex(function (x) { return x.on; }), KIND[s.panel.kind][1] + ' follows');
    }
    function pinBtn(s) {
      var f = s.panel.follow, n = f && f.slot ? panelName(f.slot) : '';
      return '<span class="zw-follow"' + (n ? ' data-src="' + f.slot + '"' : '') + '>' + Button({ icon: f && f.item ? 'pinOn' : 'pin', label: n, variant: 'ghost', size: n ? 'sm' : 'sm icon', act: 'follow', arg: s.id, title: (f ? f.item ? 'Pinned to this item' : 'Follows ' + n : 'Follows any panel') + '. Choose what it follows (⌘⌥P)' }).replace(/>([^<>]+)<\/button>$/, '><span class="lb">$1</span></button>') + '</span>';
    }
    /* a followed panel that is gone, or no longer has items to select */
    function fixFollows() {
      Object.keys(S.views).forEach(function (v) { var t = v === S.viewName ? S.tree : S.views[v]; leaves(t).concat(v === S.viewName && S.float ? [S.float] : []).forEach(function (s) {
        var f = s.panel && s.panel.follow; if (!f || !f.slot) return; var x = leaves(t).filter(function (y) { return y.id === f.slot; })[0]; if (x && x.panel && SOURCES[x.panel.kind]) return;
        delete s.panel.follow; if (v === S.viewName) { var m = KIND[s.panel.kind][1] + ' now follows any panel'; setTimeout(function () { toast(m); }, 0); syncChats(); }
      }); });
    }
    function openView(name) {
      if (S.float) closeFloat();
      S.surface = 'view'; if (name === S.viewName || !S.views[name]) return;
      S.lastFocus = S.lastFocus || {}; S.lastFocus[S.viewName] = S.focus;
      S.viewName = name; S.tree = S.views[name]; S.focus = S.lastFocus[name]; if (!slotOf(S.focus)) S.focus = leaves(S.tree)[0].id; bindActive(); setFocus(S.focus); syncChats();
    }
    /* views save themselves: S.views[S.viewName] is always the open tree */
    function freshIds(n) {
      var ids = {}, t = (function go(n) { if (n.axis) return { axis: n.axis, ratio: n.ratio, a: go(n.a), b: go(n.b) }; ids[n.id] = 'n' + nextSlot++; return { id: ids[n.id], panel: n.panel ? clone(n.panel) : null }; })(n);
      leaves(t).forEach(function (s) { var f = s.panel && s.panel.follow; if (f && f.slot) f.slot = ids[f.slot]; }); return t;
    }
    function newView(name, from) { keepTree(); S.views[name] = from ? freshIds(S.views[from]) : { id: 'n' + nextSlot++, panel: null }; hint = 'Created view ' + name + (from ? ' from ' + from : ''); openView(name); }
    function renameView(name) { var old = S.viewName, o = {}; keepTree(); if (name === old) return; Object.keys(S.views).forEach(function (v) { o[v === old ? name : v] = S.views[v]; }); S.views = o; S.viewName = name; hint = 'Renamed view ' + old + ' to ' + name; }
    function deleteView() { var ks = Object.keys(S.views), old = S.viewName, i = ks.indexOf(old); if (ks.length < 2) return; keepTree(); openView(ks[i + 1] || ks[i - 1]); delete S.views[old]; hint = 'Deleted view ' + old; }
    /* ---------- Shepherd and Resolve blockers (doc/redesign/supervision.md) ----------
       S.shep is what the shepherd is doing (live, never undone). What you decide is undoable: whether it runs,
       which tasks are left to you or go first, and which blockers you skipped. */
    function opsKept() { return { run: S.shep.run, hold: S.shep.hold, front: S.shep.front, skip: S.blk.skip }; }
    function opsLive(id, o) { /* changes made by agents: kept out of undo */
      track(); S.shep.live[id] = Object.assign(S.shep.live[id] || {}, clone(o)); Object.assign(byId(id), clone(o)); S.base = { d: durable(), view: S.viewName, focus: S.focus };
    }
    function opsReapply() { Object.keys(S.shep.live).forEach(function (id) { var it = byId(id), l = S.shep.live[id]; if (it && (l.force || !(it.decision && it.decision.answer))) Object.assign(it, clone(l)); }); }
    function collItems(name) { var c = S.configs[name] || [{ kind: 'filter', f: 'Type', op: 'is', v: 'Task' }]; return S.items.filter(function (it) { return it.type === 'Task' && c.every(function (x) { return x.kind !== 'filter' || matches(it, x); }); }); }
    function opsSource(s, kind) { return (s && s.panel && s.panel.source) || (kind === 'shepherd' ? 'Stalled' : 'Needs my decision'); }
    function openDec(it) { return it && it.decision && !it.decision.answer; }
    function recOf(id) { return S.shep.rec[id] || (byId(id) && byId(id).status === 'Stalled' ? { g: 'queue', why: 'Nothing is working on it', since: Date.now(), log: [], script: [['Finding out why it stopped'], ['Started it again']], end: { g: 'watch', now: 'Working on its own', next: 20 } } : null); }
    function groupOf(id) { var r = recOf(id); if (!r) return null; if (S.shep.hold.indexOf(id) >= 0) return 'hold'; if (r.g === 'you' && !openDec(byId(id))) return 'watch'; return r.g; }
    function mins(t) { var m = Math.max(0, Math.round((t - Date.now()) / 60000)); return m < 1 ? 'a moment' : m + ' min'; }
    function dur(t) { var m = Math.floor((Date.now() - t) / 60000); return m < 1 ? 'just now' : m < 60 ? m + ' min' : Math.floor(m / 60) + ' h ' + (m % 60) + ' min'; }
    var SHEP_GROUPS = [['held', 'Being shepherded'], ['queue', 'Up next'], ['watch', 'Moving again'], ['gap', 'Waiting for a fix to tod'], ['you', 'Handed to you'], ['hold', 'Left to you'], ['done', 'Finished']];
    function queueIds(s) {
      var scope = collItems(opsSource(s, 'shepherd')).map(function (i) { return i.id; }), f = S.shep.front;
      return S.items.filter(function (it) { return groupOf(it.id) === 'queue' && scope.indexOf(it.id) >= 0; }).sort(function (a, b) { var x = f.indexOf(a.id), y = f.indexOf(b.id); return (x < 0 ? 99 : x) - (y < 0 ? 99 : y) || recOf(a.id).since - recOf(b.id).since; }).map(function (i) { return i.id; });
    }
    function shepRows(s) {
      var out = []; SHEP_GROUPS.forEach(function (g) {
        var ids = g[0] === 'queue' ? queueIds(s) : S.items.filter(function (it) { return groupOf(it.id) === g[0]; }).map(function (i) { return i.id; });
        if (!ids.length) return; out.push({ id: 'g:' + g[0], g: g[0], label: g[1], n: ids.length });
        if (!S.shep.shut[g[0]]) ids.forEach(function (id, i) { out.push({ id: id, g: g[0], i: i }); });
      });
      var holding = S.shep.gaps.filter(function (g) { return g.st !== 'live' && g.tasks.some(function (t) { var x = S.shep.rec[t]; return x && x.g === 'gap'; }); });
      if (holding.length) { out.push({ id: 'g:gaps', g: 'gaps', label: 'Problems in tod', n: holding.length }); if (!S.shep.shut.gaps) holding.forEach(function (x) { out.push({ id: 'fix:' + x.id, g: 'gaps', gap: x }); }); }
      return out;
    }
    function shepSlot() { return allSlots().filter(function (x) { return x.panel && x.panel.kind === 'shepherd'; })[0]; }
    function heldIds() { return S.items.filter(function (it) { return groupOf(it.id) === 'held'; }).map(function (i) { return i.id; }); }
    function rowGlyph(r) {
      if (r.g === 'held') return S.shep.rec[r.id].paused ? StatusIcon({ status: 'Waiting' }).replace(/Waiting/g, 'Paused') : StatusIcon({ status: 'Working' }); if (r.g === 'queue') return StatusIcon({ status: 'Stalled' });
      return StatusIcon({ status: byId(r.id).status || 'Waiting' });
    }
    function rowText(r) {
      var x = recOf(r.id); if (r.g === 'queue') return x.why; if (r.g === 'hold') return 'The shepherd leaves this one alone';
      if (r.g === 'watch' && x.g === 'you') return byId(r.id).status === 'Waiting' ? byId(r.id).decision.answer : 'You answered. Working again';
      return x.now + (x.paused ? '. Paused' : x.stop ? '. Pauses after this step' : '');
    }
    function rowEnd(r) {
      var x = recOf(r.id); if (r.g === 'held') return ['Shepherd ' + x.by, dur(x.since)]; if (r.g === 'queue') return [r.i === 0 && S.shep.run === 'on' ? 'Next' : '', dur(x.since)];
      if (r.g === 'watch' && x.next && x.g !== 'you') return ['', 'Looks again in ' + mins(x.next)]; return ['', ago(x.since)];
    }
    function renderShepherd(s) {
      var F = S.surface === 'view' && S.focus === s.id, P0 = S.shep, rows = shepRows(s), held = heldIds(), q = queueIds(s), src = opsSource(s, 'shepherd'), need = openIds(null).length, max = SET.shepMax, stopping = held.some(function (id) { return P0.rec[id].stop; });
      if (!rows.some(function (r) { return r.id === P0.cur; })) P0.cur = rows.length ? (rows[1] || rows[0]).id : null;
      var btn = P0.run === 'on' ? Button({ label: 'Pause', size: 'sm', act: 'op-pause', title: 'Each task stops after the step it is on (P)' }) : P0.run === 'paused' ? Button({ label: 'Resume', variant: 'primary', size: 'sm', act: 'op-resume', title: 'Carry on (P)' }) : Button({ label: 'Start', variant: 'primary', size: 'sm', act: 'op-start', title: 'Shepherd the stalled tasks (P)' });
      var work = P0.gaps.filter(function (g) { return g.st === 'try'; }).length;
      var line = P0.run === 'off' ? 'Not running' : P0.run === 'paused' ? (stopping ? 'Pausing after the current steps' : 'Paused') : held.length ? 'Shepherding ' + held.length + (held.length === 1 ? ' task' : ' tasks') : 'Nothing is stalled. Watching for more';
      var sub = P0.run === 'off' ? (q.length ? q.length + (q.length === 1 ? ' task is' : ' tasks are') + ' stalled. Start to get them moving.' : 'Nothing is stalled.') : 'Running ' + dur(P0.t0) + ' · ' + P0.moved + ' got moving · $' + P0.spent.toFixed(2) + ' spent by these tasks' + (work ? ' · trying a new build on ' + work + (work === 1 ? ' task' : ' tasks') : '');
      var body = rows.map(function (r) {
        var cur = F && r.id === P0.cur || !F && r.id === P0.cur && r.id === S.inspect ? ' cur' : '';
        if (r.label) return '<div class="z-group' + cur + '" data-act="op-row" data-arg="' + r.id + '">' + icon(P0.shut[r.g] ? 'chevR' : 'chevD') + esc(r.label) + ' <span class="n">' + r.n + '</span>' + (r.g === 'held' ? '<span class="sp"></span><span class="n" title="Most tasks shepherded at once. Change it in Settings › Shepherding">' + r.n + ' of ' + max + ' at once</span>' : r.g === 'queue' ? '<span class="sp"></span><span class="n">' + (P0.run === 'on' ? (held.length >= max ? 'Waits for a free place' : 'Picked up in a moment') : 'Waits for you to ' + (P0.run === 'off' ? 'start' : 'resume')) + '</span>' : r.g === 'you' ? '<span class="sp"></span><span class="z-link" data-act="op-goto" data-arg="blockers">Resolve blockers</span>' : '') + '</div>';
        if (r.gap) { var g = r.gap, gs = GAP_ST[g.st]; return '<div class="zo-row' + cur + '" data-act="op-row" data-arg="' + r.id + '">' + StatusIcon({ status: { working: 'Working', waiting: 'Waiting', done: 'Done' }[gs[0]] }).replace(/(aria-label|title)="[^"]*"/g, '$1="' + gs[1] + '"') + '<div class="m"><div class="ttl">' + esc(g.title) + '</div><div class="sub">' + 'Holds up ' + g.tasks.length + (g.tasks.length === 1 ? ' task' : ' tasks') + '</div></div><div class="e"><span>' + gs[1] + '</span></div></div>'; }
        var it = byId(r.id), e = rowEnd(r);
        return '<div class="zo-row' + cur + '" data-act="op-row" data-arg="' + r.id + '">' + rowGlyph(r) + '<div class="m"><div class="ttl" title="' + esc(titleOf(it)) + '">' + esc(titleOf(it)) + '</div><div class="sub">' + esc(rowText(r)) + '</div></div><div class="e"><span>' + esc(it.phase) + '</span><span>' + esc(e.filter(Boolean).join(' · ')) + '</span></div></div>';
      }).join('');
      return slotOpen(s) + '<div class="zw-slot-head">' + slotTitle('shepherd', 'Shepherd') + sourceBtn(s, src) + '<span class="sp"></span>' + btn + Button({ icon: 'more', variant: 'ghost', size: 'sm icon', act: 'op-more', arg: s.id, title: 'More' }) + '</div>' +
        '<div class="zo-sum">' + (P0.run === 'on' ? StatusIcon({ status: held.length ? 'Working' : 'Waiting', tip: false }) : StatusIcon({ status: 'Waiting', tip: false })) + '<div><div class="l">' + line + '</div><div class="z-ter z-sm">' + sub + '</div></div></div>' +
        '<div class="zw-slot-body" style="gap:2px">' + (body || '<div class="z-sec" style="padding:24px;text-align:center">No stalled tasks in ' + esc(src) + '</div>') + '</div></div>';
    }
    function sourceBtn(s, src) { return '<button class="z-btn ghost sm zo-src" data-act="op-source" data-arg="' + s.id + '" aria-haspopup="menu" title="The collection these tasks come from">' + icon('coll', 'z-ter') + esc(src) + icon('chevD', 'z-ter') + '</button>'; }

    /* the inspector's part: exactly what is happening to this task */
    function opsSection(it) {
      var r = it.type === 'Task' && recOf(it.id), g = r && groupOf(it.id), p = S.shep.pr[it.id], out = '';
      if (r) {
        var label = SHEP_GROUPS.filter(function (x) { return x[0] === g; })[0][1], gap = r.gap && S.shep.gaps.filter(function (x) { return x.id === r.gap; })[0];
        out += '<div class="zi-sec z-label">Shepherding</div><div class="z-card zo-now"><div class="hd">' + rowGlyph({ id: it.id, g: g }) + '<span class="l">' + esc(label) + '</span><span class="z-ter z-sm">' + (r.by && g !== 'queue' ? 'Shepherd ' + r.by : '') + '</span></div><div>' + esc(rowText({ id: it.id, g: g })) + '</div>' +
          '<dl class="zi-fields">' + (r.why ? '<dt>Why it stalled</dt><dd>' + esc(r.why) + '</dd>' : '') + (gap && g === 'gap' ? '<dt>Fix to tod</dt><dd>' + esc(gap.title) + ' · ' + GAP_ST[gap.st][1].toLowerCase() + '</dd>' : '') + (g === 'watch' && r.next && r.g !== 'you' ? '<dt>Looks again</dt><dd>In ' + mins(r.next) + ', or sooner if it stops</dd>' : '') + '</dl>' +
          (r.log.length ? '<div class="zo-log">' + r.log.slice(0, 7).map(function (l, i) { return '<div><span class="t">' + ago(l[0]) + '</span><span' + (i ? '' : ' class="new"') + '>' + esc(l[1]) + '</span></div>'; }).join('') + '</div>' : '') +
          (g === 'done' || g === 'you' ? '' : '<div class="z-opts">' + (g === 'queue' ? Button({ label: 'Do this next', size: 'sm', act: 'op-front', arg: it.id }) : '') + (g === 'hold' ? Button({ label: 'Give it back to the shepherd', size: 'sm', act: 'op-hold', arg: it.id }) : Button({ label: 'Leave it to me', variant: g === 'queue' ? 'ghost' : '', size: 'sm', act: 'op-hold', arg: it.id, title: 'The shepherd stops touching this task' })) + '</div>') + '</div>';
      }
      if (p && /^PR draft/.test(it.phase)) { var rd = isReady(p); out += '<div class="zi-sec z-label">Ready for you when</div>' + readyList(p, rd); }
      return out;
    }
    function readyList(p) { return '<div class="zo-ready">' + readiness(p).map(function (r) { return '<div>' + (r[0] ? StatusIcon({ status: 'Done', tip: false }) : StatusIcon({ status: 'Waiting', tip: false })) + '<span class="k">' + r[1] + '</span><span class="' + (r[0] ? 'z-ter' : '') + '">' + esc(r[2]) + '</span></div>'; }).join('') + '</div>'; }

    /* ---------- Resolve blockers ---------- */
    function isDraft(it) { return it.decision && it.decision.kind === 'draft'; }
    function openIds(s) { var l = s ? collItems(opsSource(s, 'blockers')) : S.items; return l.filter(openDec).map(function (i) { return i.id; }); }
    function blkRows(s) {
      var B = S.blk, o = openIds(s), sk = B.skip, r = [], add = function (t, k, ids) { if (ids.length) { r.push({ label: t, n: ids.length }); ids.forEach(function (id) { r.push({ id: id, k: k }); }); } };
      add('Decide', 'open', o.filter(function (id) { return sk.indexOf(id) < 0 && !isDraft(byId(id)); }));
      add('Look over the draft', 'open', o.filter(function (id) { return sk.indexOf(id) < 0 && isDraft(byId(id)); }));
      add('Skipped for now', 'skip', o.filter(function (id) { return sk.indexOf(id) >= 0; }));
      add('An agent is trying first', 'agent', Object.keys(B.agent));
      add('Resolved', 'done', B.done.filter(function (id) { return byId(id).decision && byId(id).decision.answer; }));
      return r;
    }
    function blkCur(s) { var r = blkRows(s).filter(function (x) { return x.id; }); if (!r.some(function (x) { return x.id === S.blk.cur; })) { var f = r.filter(function (x) { return x.k === 'open'; })[0] || r[0]; S.blk.cur = f ? f.id : null; } return S.blk.cur; }
    function blkGo(id) { if (id && id !== S.blk.cur) { S.blk.cur = id; S.blk.note = false; if (S.blk.secret) { delete S.blk.text[S.blk.secret]; S.blk.secret = null; } } if (id) select(id, ofKind('blockers')); }
    function blkNextId(s, from) { var l = blkRows(s).filter(function (x) { return x.k === 'open'; }).map(function (x) { return x.id; }), i = l.indexOf(from); return l[i + 1] || l.filter(function (x) { return x !== from; })[0] || null; }
    function renderBlockers(s) {
      var F = S.surface === 'view' && S.focus === s.id, B = S.blk, cur = blkCur(s), rows = blkRows(s), src = opsSource(s, 'blockers'), left = openIds(s).length;
      var q = rows.map(function (r) {
        if (r.label) return '<div class="zb-g">' + esc(r.label) + ' <span>' + r.n + '</span></div>';
        var it = byId(r.id), b = BRIEFS[r.id], sub = r.k === 'done' ? it.decision.answer : r.k === 'agent' ? B.agent[r.id].now : B.writing[r.id] ? 'Writing the brief' : b ? b.short : 'Answer a question';
        return '<div class="zo-row' + (r.id === cur ? ' cur' : '') + (r.k === 'done' ? ' past' : '') + '" data-act="op-bl" data-arg="' + r.id + '">' + (r.k === 'done' ? StatusIcon({ status: 'Done' }) : r.k === 'agent' || B.writing[r.id] ? StatusIcon({ status: 'Working' }) : StatusIcon({ status: it.status })) + '<div class="m"><div class="ttl" title="' + esc(titleOf(it)) + '">' + esc(titleOf(it)) + '</div><div class="sub">' + esc(sub) + '</div></div><div class="e"><span>' + (r.k === 'open' || r.k === 'skip' ? esc(it.decision.age || '') : '') + '</span></div></div>';
      }).join('');
      var none = !left && cur == null;
      return slotOpen(s, 'zb-slot') + '<div class="zw-slot-head">' + slotTitle('blockers', 'Resolve blockers') + sourceBtn(s, src) + '<span class="sp"></span><span class="z-ter z-sm" style="white-space:nowrap">' + (left ? left + ' left' : 'All clear') + '</span></div>' +
        (none ? '<div class="z-sec" style="padding:48px 24px;text-align:center"><div class="zb-big">Nothing needs you</div>New ones appear here by themselves.</div></div>' :
        '<div class="zb"><div class="zb-q zw-slot-body">' + q + '</div><div class="zb-r">' + renderBrief(cur, F, s) + '</div></div></div>');
    }
    function facts(it) { var p = S.shep.pr[it.id]; return '<div class="zb-meta"><span>' + esc(it.phase) + '</span>' + (p ? '<span class="z-link" data-act="toast" data-arg="Opens the pull request on GitHub">PR #' + p.n + '</span><span>' + p.size + '</span>' : '') + (openDec(it) ? '<span>' + (it.decision.age === 'now' ? 'Just arrived' : 'Waiting ' + it.decision.age) + '</span>' : '') + '</div>'; }
    function briefGraph(id) {
      var b = BRIEFS[id], sel = b.code ? (S.blk.node[id] || b.start) : null;
      return { key: 'brief-' + id, label: 'How it works', act: b.code ? 'op-node' : '', inline: true, selected: sel, nodes: b.nodes.map(function (n) { return { id: n[0], label: n[1], sub: n[2], mark: n[3], col: n[4], row: n[5] }; }), edges: b.edges.map(function (e) { return { from: e[0], to: e[1], label: e[2] }; }) };
    }
    function codeHtml(c) { var n = c[2]; return '<div class="zb-code"><div class="hd"><span class="z-mono">' + esc(c[1]) + '</span><span class="z-link z-sm" data-act="toast" data-arg="Opens the file in your editor">Open</span></div><pre>' + c[3].map(function (l) { var k = l[0] === '+' ? 'add' : l[0] === '-' ? 'del' : '', t = k ? l.slice(1) : l, no = k === 'del' ? '' : n++; return '<div class="' + k + '"><i>' + no + '</i><b>' + (k === 'add' ? '+' : k === 'del' ? '−' : ' ') + '</b>' + esc(t) + '</div>'; }).join('') + '</pre></div>'; }
    function renderBrief(id, F, s) {
      var it = byId(id), B = S.blk, b = BRIEFS[id], d = it.decision, ag = B.agent[id], top = '<div class="zb-main" data-sk="' + id + '">' + facts(it) + '<h1>' + esc(titleOf(it)) + '</h1>';
      if (ag) return top + '<div class="z-card"><div class="q">An agent is trying this first</div><div class="z-sec">' + esc(ag.why) + '</div><div class="zo-log">' + ag.log.map(function (l, i) { return '<div><span class="t">' + ago(l[0]) + '</span><span' + (i ? '' : ' class="new"') + '>' + esc(l[1]) + '</span></div>'; }).join('') + '</div></div><div class="z-sec">It comes to you only if the agent can’t clear it.</div></div>';
      var done = d.answer ? '<div class="z-card decision resolved"><div class="z-label">Resolved</div><div class="q">' + esc(d.q) + '</div><div>' + Badge({ label: d.answer, tone: 'success', icon: 'Done' }) + '</div></div>' : '';
      if (B.writing[id]) return top + (b ? '' : '') + '<div class="z-card"><div style="display:flex;gap:8px;align-items:center">' + StatusIcon({ status: 'Working', tip: false }) + '<span class="q">Writing the brief</span></div><div class="z-sec">An agent is reading the change and what it touches. You can decide before it is done.</div></div>' + (isDraft(it) ? readyList(S.shep.pr[id]) : '') + '</div>' + blkFoot(it, F, s);
      if (!b) return top + (done || askCard(it, {}, F)) + '</div>' + blkFoot(it, F, s);
      if (isDraft(it)) {
        var g = briefGraph(id), c = b.code[g.selected];
        return top + done + '<div class="zb-p">' + esc(b.why) + '</div>' +
          b.warn.map(function (w) { return '<div class="zb-warn" data-act="op-node" data-arg="' + w[0] + '">' + icon('alert') + '<span>' + esc(w[1]) + '</span><span class="z-link z-sm">Show</span></div>'; }).join('') +
          '<div class="zb-fig">' + GraphView(g) + '</div><div class="zb-part"><div class="hd"><span class="l">' + esc(b.nodes.filter(function (n) { return n[0] === g.selected; })[0][1]) + '</span>' + markBadge(b.nodes.filter(function (n) { return n[0] === g.selected; })[0][3]) + '</div><div class="zb-p">' + esc(c[0]) + '</div>' + codeHtml(c) + '</div>' +
          '<div class="zi-sec z-label">Why it is ready</div>' + readyList(S.shep.pr[id]) + '</div>' + blkFoot(it, F, s);
      }
      return top + (done || askCard(it, b, F)) + '<div class="zb-p">' + esc(b.why) + '</div><figure class="zb-fig">' + GraphView(briefGraph(id)) + '</figure><div class="z-sec z-sm">' + esc(b.cap) + '</div>' +
        '<div class="zi-sec z-label">Requirements it touches</div>' + b.obl.map(function (o) { var x = byId(o[0]); return '<div class="zb-li">' + icon('req', 'z-ter') + '<span><span class="' + (x ? 'z-link" data-act="inspect" data-arg="' + o[0] : 'l') + '">' + esc(x ? x.title : o[0]) + '</span>. ' + esc(o[1]) + '</span></div>'; }).join('') +
        '<div class="zi-sec z-label">What was found</div>' + b.ev.map(function (e) { return '<div class="zb-li">' + icon('check', 'z-ter') + '<span>' + esc(e) + '</span></div>'; }).join('') +
        (b.also.length ? '<div class="zi-sec z-label">Also affected</div>' + b.also.map(function (e) { return '<div class="zb-li">' + icon('link', 'z-ter') + '<span>' + esc(e) + '</span></div>'; }).join('') : '') + '</div>' + blkFoot(it, F, s);
    }
    function markBadge(m) { return Badge({ label: { changed: 'Changed', affected: 'Affected', same: 'Not changed', fails: 'Fails here' }[m], tone: m === 'changed' ? 'accent' : m === 'affected' ? 'warning' : m === 'fails' ? 'danger' : '' }); }
    function blkInput(id, ph, btn) { return '<div class="zb-in"><input id="zw-blk-in" data-item="' + id + '" placeholder="' + ph + '" value="' + esc(S.blk.text[id] || '') + '">' + Button({ label: btn, size: 'sm', act: 'op-text', arg: id }) + '</div>'; }
    function blkOption(id, k, s) {
      var d = byId(id).decision; if (d.kind !== 'credential' || k === 1) { blkAnswer(id, d.options[k], s); return; }
      if (k === 0) { S.blk.secret = id; focusBlk = true; } else toast('WEBHOOK_SECRET is still not set. Enter its value, or set it in the task’s environment, then Retry');
    }
    /* a credential's value is never put back in the page, so redrawing cannot show it */
    function secretInput(id) { return '<div class="zb-in"><input id="zw-blk-in" type="password" autocomplete="off" data-item="' + id + '" placeholder="Value (never shown again)">' + Button({ label: 'Save', size: 'sm', act: 'op-text', arg: id }) + '</div>'; }
    function askCard(it, b, F) {
      var d = it.decision, asks = d.kind === 'credential';
      return '<div class="z-card decision zb-ask"><div class="q">' + esc(d.q) + '</div>' + d.options.map(function (o, i) { var x = (b.opts || [])[i]; return '<button class="zb-opt" data-act="op-answer" data-arg="' + it.id + '|' + i + '"><span class="z-kbd">' + (i + 1) + '</span><span class="b"><span class="l">' + esc(o) + (b.rec === i ? ' ' + Badge({ label: 'Recommended', tone: 'info' }) : '') + '</span>' + (x ? '<span>' + esc(x.what) + '</span><span class="z-ter">' + esc(x.then) + '</span>' : '') + (b.rec === i ? '<span class="z-ter">Why: ' + esc(b.because) + '</span>' : '') + '</span></button>'; }).join('') +
        (asks ? (S.blk.secret === it.id ? secretInput(it.id) : '') : blkInput(it.id, 'Or answer in your own words', 'Answer')) + '</div>';
    }
    function blkFoot(it, F, s) {
      var B = S.blk, id = it.id, draft = isDraft(it), open = openDec(it), more = blkNextId(s, id), side = Button({ label: 'Discuss', variant: 'ghost', size: 'sm', act: 'op-chat', arg: id, title: 'Talk it over with an agent (D)' });
      if (!open) return '<div class="zb-foot"><span class="sp"></span>' + side + (more ? Button({ label: 'Next', size: 'sm', act: 'op-next', hint: F ? 'N' : '' }) : '') + '</div>';
      var act = '';
      if (draft && B.note) act = blkInput(id, 'What should change?', 'Send it back');
      else if (draft && B.busy === id) act = '<span style="display:flex;gap:8px;align-items:center">' + StatusIcon({ status: 'Working', tip: false }) + 'Marking it ready and asking ' + esc(B.who[id]) + '</span>';
      else if (draft) act = pickBtn('who', id, 'Reviewer', B.who[id], 'R') + pickBtn('prio', id, 'Priority', B.prio[id] || 'Medium', 'P') + Button({ label: 'Mark ready', variant: 'primary', size: 'sm', act: 'op-ready', arg: id, title: 'Takes the pull request out of draft and asks the reviewer', hint: F ? '1' : '' }) + Button({ label: 'Send it back…', size: 'sm', act: 'op-back', arg: id, hint: F ? '2' : '' });
      return '<div class="zb-foot">' + act + '<span class="sp"></span>' + side + Button({ label: 'Skip', variant: 'ghost', size: 'sm', act: 'op-next', hint: F ? 'N' : '', title: 'Skip for now. Nothing changes; it stays in the queue' }) + '</div>';
    }
    function pickBtn(k, id, label, v, key) { return '<button class="zs-sel zb-pick" data-act="op-pick" data-arg="' + k + '|' + id + '" aria-haspopup="listbox" title="' + label + ' (' + key + ')"><span class="z-ter">' + label + '</span> ' + esc(v || 'Choose') + icon('chevD', 'z-ter') + '</button>'; }
    function openPick(sel, items, i, title) { var t = el.querySelector(sel); if (!t) return; var r = t.getBoundingClientRect(), b = el.getBoundingClientRect(), h = items.length * 28 + 12 + (title ? 37 : 0), y = r.bottom - b.top + 4; if (y + h > b.height - 8) y = r.top - b.top - h - 4; S.menu = { kind: 'pick', items: items, title: title, x: Math.max(8, Math.min(b.width - 232, r.left - b.left)), y: Math.max(8, y), i: Math.max(0, i || 0) }; render(); el.focus(); }
    function inSlot(x) { return '[data-slot="' + S.focus + '"] ' + x; }
    function pickPerson(k, id, then) { var l = k === 'who' ? REVIEWERS : PRIORITIES, now = k === 'who' ? S.blk.who[id] : S.blk.prio[id] || 'Medium'; openPick(inSlot('[data-act="op-pick"][data-arg="' + k + '|' + id + '"]'), l.map(function (v) { return { l: v, on: v === now, run: function () { S.blk[k][id] = v; if (then) then(); } }; }), l.indexOf(now)); }
    function blkDone(id, s) { if (S.blk.done.indexOf(id) < 0) S.blk.done.push(id); delete S.blk.text[id]; S.blk.note = false; var n = blkNextId(s, id); if (n && S.blk.cur === id) blkGo(n); }
    function blkAnswer(id, text, s) { var it = byId(id); if (!openDec(it)) return; hint = 'Answered ' + text + ' · ' + titleOf(it); it.decision.answer = text; it.decision.when = 'now'; it.status = 'Working'; blkDone(id, s); say(text + ' · ' + titleOf(it)); }
    function blkReady(id, s) {
      if (S.blk.busy) return; if (!S.blk.who[id]) { pickPerson('who', id, function () { blkReady(id, s); }); return; }
      var who = S.blk.who[id], t = titleOf(byId(id)); S.blk.busy = id; render();
      setTimeout(function () { S.blk.busy = null; if (!openDec(byId(id))) return; opsLive(id, { status: 'Waiting', phase: 'PR review', force: true, decision: Object.assign({}, byId(id).decision, { answer: 'Ready · ' + who + ' reviews it', when: 'now' }) }); note('Marked ready and asked ' + who + ' · ' + t); blkDone(id, s); toast(who + ' was asked to review · ' + t); }, 1200);
    }
    function blkSkip(s) {
      var id = blkCur(s), n = blkNextId(s, id); if (openDec(byId(id)) && S.blk.skip.indexOf(id) < 0) { S.blk.skip = S.blk.skip.concat(id); hint = 'Skipped for now · ' + titleOf(byId(id)); }
      if (n) blkGo(n); else { var sk = openIds(s); if (sk.length) { S.blk.skip = []; hint = hint || 'Went back to the skipped ones'; blkGo(sk[0]); toast('That was the last one. Starting again with the skipped ones'); } }
    }
    function showBrief(id) { goPanel('blockers'); S.blk.cur = id; S.blk.note = false; select(id, S.focus); }
    /* the panel in this view, else the view that has it, else a floating one */
    function goPanel(kind) {
      var here = leaves(S.tree).some(function (x) { return x.panel && x.panel.kind === kind; });
      if (!here) { var v = Object.keys(S.views).filter(function (n) { return leaves(S.views[n]).some(function (x) { return x.panel && x.panel.kind === kind; }); })[0]; if (v) openView(v); }
      goKind(kind); if (kind === 'blockers') blkGo(blkCur(slotOf(S.focus)));
    }
    function shepRun(r) { var P0 = S.shep; hint = { on: P0.run === 'off' ? 'Started the shepherd' : 'Resumed the shepherd', paused: 'Paused the shepherd', off: 'Stopped the shepherd' }[r]; if (r === 'on' && P0.run === 'off') { P0.t0 = Date.now(); P0.moved = 0; P0.spent = 0; } P0.run = r; }
    function shepHold(id) { var h = S.shep.hold, on = h.indexOf(id) >= 0; hint = (on ? 'Gave back to the shepherd · ' : 'Left to me · ') + titleOf(byId(id)); S.shep.hold = on ? h.filter(function (x) { return x !== id; }) : h.concat(id); }
    function shepFront(id) { hint = 'Moved to the front · ' + titleOf(byId(id)); S.shep.front = [id].concat(S.shep.front.filter(function (x) { return x !== id; })); }
    function slotArg(id) { return slotOf(id) || slotOf(S.focus); }
    function opsAct(a, arg, t) {
      var s = slotOf(S.focus), p = (arg || '').split('|');
      switch (a) {
        case 'pause': shepRun('paused'); break; case 'resume': case 'start': shepRun('on'); break;
        case 'more': openPick(inSlot('[data-act="op-more"]'), (S.shep.run === 'off' ? [] : [{ l: 'Stop shepherding', run: function () { shepRun('off'); } }]).concat([{ l: 'Shepherding settings', run: function () { openSettings('shepherding'); openPage('shepherding'); S.sf = 1; } }])); return true;
        case 'source': var sl = slotArg(arg), k = sl.panel.kind, now = opsSource(sl, k); openPick(inSlot('[data-act="op-source"]'), Object.keys(S.configs).map(function (c) { return { l: c, on: c === now, run: function () { sl.panel.source = c; hint = KIND[k][1] + ' now takes tasks from ' + c; } }; }), Object.keys(S.configs).indexOf(now)); return true;
        case 'menu': var m = S.menu.items[+arg]; S.menu = null; m.run(); if (S.menu) return true; break;
        case 'row': S.shep.cur = arg; if (arg.indexOf('g:') === 0) S.shep.shut[arg.slice(2)] = !S.shep.shut[arg.slice(2)]; else shepInspect(arg); break;
        case 'goto': goPanel(arg); break; case 'hold': shepHold(arg); break; case 'front': shepFront(arg); break;
        case 'bl': blkGo(arg); break; case 'node': S.blk.node[S.blk.cur] = arg; break;
        case 'answer': blkOption(p[0], +p[1], s); break;
        case 'text': var tx = (S.blk.text[arg] || '').trim(), sec = S.blk.secret === arg; if (sec) { delete S.blk.text[arg]; if (!tx) { toast('Enter the value first'); break; } S.blk.secret = null; blkAnswer(arg, 'Credential saved', s); break; } if (!tx) { toast(isDraft(byId(arg)) ? 'Say what should change first' : 'Write an answer first'); break; } blkAnswer(arg, (isDraft(byId(arg)) ? 'Sent back: ' : '') + tx, s); break;
        case 'pick': pickPerson(p[0], p[1]); return true;
        case 'ready': blkReady(arg, s); if (S.menu) return true; break; case 'back': S.blk.note = true; focusBlk = true; break;
        case 'next': blkSkip(s); break; case 'chat': chatAbout(arg); break; case 'brief': showBrief(arg); break;
      }
      return false;
    }
    var focusBlk = false;
    function shepInspect(id) { select(id, ofKind('shepherd')); }
    function opsKey(e, k, kind) {
      if (e.metaKey || e.ctrlKey || e.altKey) return false; var s = slotOf(S.focus), d = k === 'ArrowDown' ? 1 : k === 'ArrowUp' ? -1 : 0, low = k.toLowerCase(), used = true, menu = false;
      if (kind === 'shepherd') {
        var rows = shepRows(s), c = S.shep.cur, i = rows.findIndex(function (r) { return r.id === c; }), g = rows[i] && rows[i].g, task = byId(c);
        if (d) { if (rows[i + d]) { S.shep.cur = rows[i + d].id; if (byId(S.shep.cur) || S.shep.cur.indexOf('fix:') === 0) shepInspect(S.shep.cur); } }
        else if (k === 'ArrowLeft' || k === 'ArrowRight') { if (rows[i] && rows[i].label) S.shep.shut[g] = k === 'ArrowLeft'; else if (k === 'ArrowLeft' && g) S.shep.cur = 'g:' + g; }
        else if (k === 'Enter') { if (task) { shepInspect(c); showItem(c); } else if (c) opsAct('row', c); }
        else if (low === 'p') shepRun(S.shep.run === 'on' ? 'paused' : 'on'); else if (low === 'l' && task && g !== 'done' && g !== 'you') shepHold(c); else if (low === 'f' && g === 'queue' && task) shepFront(c); else used = false;
      } else {
        var id = blkCur(s), it = byId(id), open = openDec(it), dr = it && isDraft(it), l = blkRows(s).filter(function (x) { return x.id; }), j = l.findIndex(function (x) { return x.id === id; }), b = BRIEFS[id];
        if (d) { if (l[j + d]) blkGo(l[j + d].id); }
        else if ((k === 'ArrowLeft' || k === 'ArrowRight') && b && b.code && !S.blk.writing[id]) { var ns = b.nodes.map(function (n) { return n[0]; }), ni = ns.indexOf(S.blk.node[id] || b.start); S.blk.node[id] = ns[Math.max(0, Math.min(ns.length - 1, ni + (k === 'ArrowRight' ? 1 : -1)))]; }
        else if (k === ' ') { var mb = slotEl(S.focus).querySelector('.zb-main'); if (mb) mb.scrollTop += (e.shiftKey ? -1 : 1) * mb.clientHeight * 0.8; e.preventDefault(); return true; }
        else if (low === 'n') blkSkip(s); else if (low === 'd' && it) { e.preventDefault(); chatAbout(id); render(); return true; }
        else if (open && dr && k === '1') { blkReady(id, s); menu = !!S.menu; } else if (open && dr && k === '2') { S.blk.note = true; focusBlk = true; }
        else if (open && dr && (low === 'r' || low === 'p')) { pickPerson(low === 'r' ? 'who' : 'prio', id); menu = true; }
        else if (open && !dr && /^[1-9]$/.test(k) && it.decision.options[+k - 1]) blkOption(id, +k - 1, s);
        else if (open && !dr && k === 'Enter') { if (it.decision.kind === 'credential') blkOption(id, 0, s); focusBlk = true; } else used = false;
      }
      if (used) { e.preventDefault(); if (!menu) render(); } return used;
    }
    function opsHelp(kind, s, sec) {
      if (kind === 'shepherd') {
        var rows = shepRows(s), r = rows.filter(function (x) { return x.id === S.shep.cur; })[0], g = r && r.g, task = r && !r.label && !r.gap;
        sec('Shepherd', [['↑ ↓', 'Move'], r && r.label ? ['← →', 'Close or open the group'] : null, task ? ['↵', 'Open in the inspector'] : r ? ['↵', r.label ? 'Close or open the group' : 'Show or hide the details'] : null, g === 'queue' && task ? ['F', 'Do this one next'] : null, task && g !== 'done' && g !== 'you' ? ['L', g === 'hold' ? 'Give it back to the shepherd' : 'Leave it to me'] : null, ['P', S.shep.run === 'on' ? 'Pause' : S.shep.run === 'paused' ? 'Resume' : 'Start']]);
      } else {
        var it = byId(blkCur(s)), o = it && openDec(it), dr = it && isDraft(it);
        sec('Resolve blockers', [it ? ['↑ ↓', 'Previous or next task'] : null, o && !dr ? ['1–' + it.decision.options.length, 'Answer: ' + it.decision.options.join(' / ')] : null, o && !dr ? ['↵', it.decision.kind === 'credential' ? 'Enter the value' : 'Answer in your own words'] : null, o && dr ? ['1', 'Mark ready and ask for review'] : null, o && dr ? ['2', 'Send it back with a note'] : null, o && dr ? ['R / P', 'Choose the reviewer or priority'] : null, dr ? ['← →', 'Previous or next part of the diagram'] : null, it ? ['Space', 'Scroll the brief (⇧ for up)'] : null, it ? ['N', 'Skip for now'] : null, it ? ['D', 'Discuss with an agent'] : null]);
      }
    }
    /* the mock agents: one small step every few seconds */
    function opsTick() {
      var P0 = S.shep, B = S.blk, now = Date.now(), logTo = function (r, t) { r.now = t; r.since = now; r.log.unshift([now, t]); };
      var held = heldIds();
      if (P0.run !== 'on') {
        var h = held.filter(function (id) { return !P0.rec[id].paused; }); h.forEach(function (id) { P0.rec[id].stop = true; });
        if (h.length && P0.tick % 2) { var pr = P0.rec[h[0]]; pr.paused = true; pr.stop = false; }
        if (P0.run === 'off') held.forEach(function (id) { var r = P0.rec[id]; if (r.paused) { r.g = 'watch'; r.now = 'Left running when you stopped'; r.next = null; r.paused = r.stop = false; } });
      } else {
        held.forEach(function (id) { P0.rec[id].stop = P0.rec[id].paused = false; });
        if (held.length) {
          var id = held.slice().sort(function (a, b) { return P0.rec[a].since - P0.rec[b].since; })[0], r = P0.rec[id], st = r.script && r.script.shift(); P0.spent += 0.18;
          if (st) { logTo(r, st[0]); if (st[1]) Object.assign(P0.pr[id], st[1]); }
          else { var en = r.end; r.g = en.g; logTo(r, en.now); r.next = en.next ? now + en.next * 60000 : null; if (en.live) opsLive(id, en.live); P0.moved++; if (en.g === 'you') B.writing[id] = 3; }
        }
        if (heldIds().length < SET.shepMax && P0.tick % 2 === 0) { var nx = queueIds(shepSlot() || { panel: {} })[0]; if (nx) { var q = P0.rec[nx] = recOf(nx); q.g = 'held'; q.by = 1 + P0.tick % 2; logTo(q, 'Picked up. Reading what happened'); P0.front = P0.front.filter(function (x) { return x !== nx; }); opsLive(nx, { status: 'Working' }); } }
        P0.gaps.forEach(function (g) { if (++g.at < (g.st === 'wait' ? 12 : 8) || g.st === 'live') return; if (g.st === 'wait' && P0.gaps.some(function (x) { return x.st === 'try'; })) return; g.at = 0; g.st = { wait: 'try', 'try': 'live' }[g.st]; if (g.st === 'live') g.tasks.forEach(function (t) { var x = P0.rec[t]; if (x && x.g === 'gap') { x.g = 'queue'; x.why = 'The fix to tod is in. Ready to try again'; x.since = now; opsLive(t, { status: 'Stalled' }); } }); });
      }
      Object.keys(B.writing).forEach(function (id) { if (--B.writing[id] <= 0) delete B.writing[id]; });
      Object.keys(B.agent).forEach(function (id) { var a = B.agent[id], x = a.script.shift(); if (x) { a.now = x; a.log.unshift([now, x]); } else { delete B.agent[id]; opsLive(id, a.end); } });
      P0.tick++;
    }
    var quiet = false, P0tick = setInterval(function () {
      if (!document.contains(el)) { clearInterval(P0tick); return; } opsTick();
      var sel = window.getSelection && String(window.getSelection()), shows = S.surface === 'view' && allSlots().some(function (x) { return x.panel && /^(shepherd|blockers|inspector|collection)$/.test(x.panel.kind); });
      if (!shows || S.palette || S.menu || S.help || S.chipEdit || tipEl || sel || push || el.querySelector('.z-graph.panning')) return; quiet = true; later();
    }, 5000);

    function keepTree() { S.views[S.viewName] = S.tree; }

    /* ---------- undo and redo (doc/redesign/undo-and-activity.md) ----------
       Everything that is saved is one snapshot. Each render compares it with the last one, so any
       action that changes saved state becomes one step, whichever code made it. */
    var hint = null;
    function durable() {
      keepTree(); var slots = {}, sug = [];
      Object.keys(S.views).forEach(function (v) { leaves(S.views[v]).forEach(function (x) {
        if (!x.panel || x.panel.kind !== 'collection') return; var st = S.bound.collection === x.id ? S : S.pst[x.id]; if (!st) return;
        var m = Object.keys(st.marks).filter(function (k) { return st.marks[k]; }).sort(), un = !st.configName && st.chips.length; if (m.length || un) slots[x.id] = { marks: m, chips: un ? st.chips : null };
      }); });
      Object.keys(S.chats).forEach(function (id) { S.chats[id].forEach(function (m, mi) { (m.changes || []).forEach(function (c, ci) { if (c.done) sug.push([id, mi, ci, c.done]); }); }); });
      return JSON.stringify({ views: S.views, items: S.items, configs: S.configs, flows: flows(), set: setWithout(SET), slots: slots, sug: sug, ops: opsKept() });
    }
    function describe(b, a) {
      var d = function (k) { return JSON.stringify(b[k]) !== JSON.stringify(a[k]); };
      if (d('items')) { var it = a.items.filter(function (x, i) { return JSON.stringify(x) !== JSON.stringify(b.items[i]); })[0]; return it && it.decision && it.decision.answer ? 'Answered ' + it.decision.answer + ' · ' + titleOf(it) : 'Changed ' + (it ? titleOf(it) : 'an item'); }
      if (d('configs')) {
        var nk = Object.keys(a.configs).filter(function (k) { return !b.configs[k]; })[0]; if (nk) return 'Created collection ' + nk;
        var n = Object.keys(a.configs).filter(function (k) { return JSON.stringify(a.configs[k]) !== JSON.stringify(b.configs[k]); })[0], t = function (o) { return (o.configs[n] || []).map(chipText); }, was = t(b), now = t(a), gone = was.filter(function (x) { return now.indexOf(x) < 0; })[0], add = now.filter(function (x) { return was.indexOf(x) < 0; })[0];
        return (gone && add ? 'Changed “' + gone + '” to “' + add + '”' : add ? 'Added “' + add + '”' : gone ? 'Removed “' + gone + '”' : 'Edited') + ' · ' + n;
      }
      if (d('set')) return describeSet(b.set, a.set);
      if (d('flows')) return 'Created workflow ' + a.flows[a.flows.length - 1].name;
      if (d('views')) return 'Changed the layout';
      if (d('ops')) return 'Changed what the shepherd does';
      if (d('slots')) { var c = function (o) { return Object.keys(o.slots).reduce(function (n, k) { return n + o.slots[k].marks.length; }, 0); }, x = c(b), y = c(a); return y > x ? 'Marked ' + (y - x) + (y - x === 1 ? ' item' : ' items') : y < x ? 'Unmarked ' + (x - y) + (x - y === 1 ? ' item' : ' items') : 'Edited an unsaved collection'; }
      return 'Changed a suggestion';
    }
    function marksOnly(b, a) { var f = function (j) { var o = JSON.parse(j); Object.keys(o.slots).forEach(function (k) { if (o.slots[k].chips) o.slots[k].marks = []; else delete o.slots[k]; }); return JSON.stringify(o); }; return f(b) === f(a); }
    function track() {
      bindActive(); var now = durable(), b = S.base; if (!b) { S.base = { d: now, view: S.viewName, focus: S.focus }; return; }
      if (now !== b.d) {
        var last = S.hist[S.pos - 1], marks = !hint && marksOnly(b.d, now);
        S.hist = S.hist.slice(0, S.pos);
        if (marks && last && last.marks && last.slot === S.focus) { last.a = now; last.label = describe(JSON.parse(last.b), JSON.parse(now)); if (last.a === last.b) S.hist.pop(); }
        else S.hist.push({ id: ++histN, label: hint || describe(JSON.parse(b.d), JSON.parse(now)), t: Date.now(), b: b.d, a: now, vb: b.view, va: S.viewName, fb: b.focus, fa: S.focus, marks: marks, slot: S.focus });
        if (S.hist.length > 512) S.hist.shift(); S.pos = S.hist.length;
      }
      hint = null; S.base = { d: now, view: S.viewName, focus: S.focus };
    }
    var histN = 0;
    /* recorded, but already outside tod: undo passes over it */
    function note(label) { track(); S.hist = S.hist.slice(0, S.pos); S.hist.push({ id: ++histN, label: label, t: Date.now(), out: true }); S.pos = S.hist.length; }
    function restore(json, view, focus) {
      var o = JSON.parse(json), was = JSON.parse(S.base.d), layout = JSON.stringify(o.views) !== JSON.stringify(was.views), local = JSON.stringify(o.slots) !== JSON.stringify(was.slots);
      S.chipEdit = null; if (S.float && kindOf('float') !== 'activity') closeFloat();
      var panels = {}; Object.keys(was.views).forEach(function (v) { leaves(was.views[v]).forEach(function (x) { panels[x.id] = JSON.stringify(x.panel); }); });
      S.items = o.items; S.shep.run = o.ops.run; S.shep.hold = o.ops.hold; S.shep.front = o.ops.front; S.blk.skip = o.ops.skip; opsReapply(); S.blk.done = S.blk.done.filter(function (id) { if (!openDec(byId(id))) return true; S.blk.cur = id; return false; }); o.ops.skip.concat(was.ops.skip).forEach(function (id) { if (o.ops.skip.indexOf(id) < 0 || was.ops.skip.indexOf(id) < 0) S.blk.cur = id; }); S.configs = o.configs; S.flows = o.flows; var moved = Object.keys(o.set).filter(function (k) { return !same(o.set[k], was.set[k]); })[0]; putSet(o.set); if (moved && S.surface === 'settings') showSetting(moved); S.views = o.views;
      S.viewName = (layout || local) && S.views[view] ? view : S.views[S.viewName] ? S.viewName : Object.keys(S.views)[0]; S.tree = S.views[S.viewName];
      Object.keys(S.views).forEach(function (v) { leaves(S.views[v]).forEach(function (x) { if (panels[x.id] && panels[x.id] !== JSON.stringify(x.panel)) forget(x.id); }); });
      Object.keys(S.chats).forEach(function (id) { S.chats[id].forEach(function (m) { (m.changes || []).forEach(function (c) { delete c.done; }); }); }); o.sug.forEach(function (g) { var m = (S.chats[g[0]] || [])[g[1]]; if (m && m.changes) m.changes[g[2]].done = g[3]; });
      if ((layout || local) && slotOf(focus) && kindOf(S.focus) !== 'activity') S.focus = focus; if (!slotOf(S.focus)) S.focus = slotOf(focus) ? focus : leaves(S.tree)[0].id;
      leaves(S.tree).forEach(function (x) { if (!x.panel || x.panel.kind !== 'collection') return; bind(x.id); var sv = o.slots[x.id]; S.marks = {}; if (sv) sv.marks.forEach(function (k) { S.marks[k] = true; }); if (!S.configName) S.chips = sv && sv.chips ? clone(sv.chips) : []; S.chipSel = Math.min(S.chipSel, Math.max(0, S.chips.length - 1)); });
      if (layout || local) S.surface = 'view'; bindActive(); setFocus(S.focus); S.base = { d: durable(), view: S.viewName, focus: S.focus };
    }
    function nextUndo() { for (var i = S.pos - 1; i >= 0; i--) if (!S.hist[i].out) return i; return -1; }
    function nextRedo() { for (var i = S.pos; i < S.hist.length; i++) if (!S.hist[i].out) return i; return -1; }
    function say(t) { S.toasts = S.toasts.filter(function (x) { return !x.undo; }); toast(t); S.toasts.forEach(function (x) { if (x.t === t) x.undo = true; }); }
    function undo(quiet) { track(); var i = nextUndo(); if (i < 0) { if (!quiet) say('Nothing to undo'); return false; } var h = S.hist[i]; S.pos = i; restore(h.b, h.vb, h.fb); if (!quiet) say('Undid: ' + h.label); return true; }
    function redo(quiet) { track(); var i = nextRedo(); if (i < 0) { if (!quiet) say('Nothing to redo'); return false; } var h = S.hist[i]; S.pos = i + 1; restore(h.a, h.va, h.fa); if (!quiet) say('Redid: ' + h.label); return true; }
    /* Activity: undo this entry and all after it, or redo up to it */
    function goTo(id) { var i = S.hist.findIndex(function (h) { return h.id === id; }), n = 0; if (i < 0 || S.hist[i].out) return; if (i < S.pos) { while (S.pos > i && undo(true)) n++; say('Undid ' + n + (n === 1 ? ' action' : ' actions')); } else { while (S.pos <= i && redo(true)) n++; say('Redid ' + n + (n === 1 ? ' action' : ' actions')); }
      if (kindOf(S.focus) !== 'activity') goKind('activity'); /* going back past its own opening must not lose the list */ S.histId = id; }
    /* layout changes */
    var nextSlot = 1;
    function mapSlot(n, id, f) { return n.axis ? { axis: n.axis, ratio: n.ratio, a: mapSlot(n.a, id, f), b: mapSlot(n.b, id, f) } : n.id === id ? f(n) : n; }
    function without(n, id) { if (!n.axis) return n.id === id ? null : n; var a = without(n.a, id), b = without(n.b, id); return !a ? b : !b ? a : { axis: n.axis, ratio: n.ratio, a: a, b: b }; }
    function target() { if (S.focus === 'float') closeFloat(); return S.focus; }
    function splitSlot(axis) { var t = target(), id = 'n' + nextSlot++; hint = 'Split ' + slotName(t) + (axis === 'h' ? ' to the right' : ' below'); S.tree = mapSlot(S.tree, t, function (n) { return { axis: axis, ratio: 0.5, a: n, b: { id: id, panel: null } }; }); setFocus(id); openPalette('', 'panel'); }
    function removeSlot(id) {
      id = id || target(); if (leaves(S.tree).length < 2) { toast('A window needs at least one slot'); return; }
      var next = ['left', 'right', 'up', 'down'].map(function (d) { return neighbor(id, d); }).filter(Boolean)[0]; hint = 'Removed slot · ' + slotName(id);
      if (S.bound[kindOf(id)] === id) { S.pst[id] = stash(kindOf(id)); S.bound[kindOf(id)] = null; } /* kept so Undo brings back its cursor and marks */
      S.tree = without(S.tree, id); bindActive(); if (S.focus === id || !slotOf(S.focus)) setFocus(next || leaves(S.tree)[0].id);
    }
    function setPanel(kind, config) {
      var t = target(); hint = 'Showed ' + (config || (kind === 'collection' ? 'a new collection' : KIND[kind][1])) + ' in a slot'; forget(t);
      S.tree = mapSlot(S.tree, t, function () { return { id: t, panel: config ? { kind: kind, config: config } : { kind: kind } }; }); bindActive(); setFocus(t);
      if (kind === 'collection' && !config) S.chipEdit = { idx: 0, text: '' };
    }
    function toggleKeys() {
      var k = leaves(S.tree).filter(function (x) { return x.panel && x.panel.kind === 'keys'; })[0]; S.help = false;
      if (k) { if (leaves(S.tree).length > 1) removeSlot(k.id); else k.panel = null; hint = 'Closed the Keys slot'; return; }
      hint = 'Kept Keys in a slot'; S.tree = { axis: 'h', ratio: 0.82, a: S.tree, b: { id: 'n' + nextSlot++, panel: { kind: 'keys' } } };
    }
    /* Span: a slot runs across its neighbour's column (or row); the neighbour moves beside the rest of the old one.
       Works on runs of same-direction splits, so it crosses one neighbour at a time. Null when there is nothing to span. */
    function run(n, axis) { if (n.axis !== axis) return [{ n: n, w: 1 }]; return run(n.a, axis).map(function (x) { return { n: x.n, w: x.w * n.ratio }; }).concat(run(n.b, axis).map(function (x) { return { n: x.n, w: x.w * (1 - n.ratio) }; })); }
    function sum(l) { return l.reduce(function (t, x) { return t + x.w; }, 0); }
    function unrun(l, axis) { return l.length === 1 ? l[0].n : { axis: axis, ratio: l[0].w / sum(l), a: l[0].n, b: unrun(l.slice(1), axis) }; }
    function has(n, id) { return leaves(n).some(function (x) { return x.id === id; }); }
    function spanned(n, id, dir) {
      var stop = false, ax = dir === 'left' || dir === 'right' ? 'h' : 'v', cr = ax === 'h' ? 'v' : 'h', fwd = dir === 'right' || dir === 'down';
      var out = (function go(n) {
        if (!n.axis) return null;
        var l = run(n, n.axis), i = l.findIndex(function (x) { return has(x.n, id); }), r = go(l[i].n); if (stop) return null; if (r) { l[i] = { n: r, w: l[i].w }; return unrun(l, n.axis); }
        var j = i + (fwd ? 1 : -1); if (n.axis !== ax || !l[j]) return null;
        if (l[i].n.axis !== cr) { stop = true; return null; }
        var rows = run(l[i].n, cr), k = rows.findIndex(function (x) { return has(x.n, id); }), pre = rows.slice(0, k), post = rows.slice(k + 1), up = pre.length && (!post.length || sum(pre) >= sum(post)), g = up ? pre : post;
        var mine = { n: unrun(g, cr), w: l[i].w }, pair = { n: unrun(fwd ? [mine, l[j]] : [l[j], mine], ax), w: sum(g) };
        rows = up ? [pair].concat(rows.slice(k)) : rows.slice(0, k + 1).concat([pair]);
        l.splice(Math.min(i, j), 2, { n: unrun(rows, cr), w: l[i].w + l[j].w }); return unrun(l, ax);
      })(n);
      return out;
    }
    function spanSlot(dir) { var t = target(), r = spanned(S.tree, t, dir); if (!r) return; S.tree = r; hint = 'Spanned ' + slotName(t) + ' ' + dir; }
    function slotEl(id) { return el.querySelector('[data-slot="' + id + '"]'); }
    function neighbor(id, dir) {
      var e0 = slotEl(id); if (!e0) return null; var r = e0.getBoundingClientRect(), h = dir === 'left' || dir === 'right', best = null, bs = null;
      leaves(S.tree).forEach(function (x) {
        var n = x.id !== id && slotEl(x.id); if (!n) return; var q = n.getBoundingClientRect();
        var gap = dir === 'left' ? r.left - q.right : dir === 'right' ? q.left - r.right : dir === 'up' ? r.top - q.bottom : q.top - r.bottom; if (gap < -1) return;
        var a0 = h ? r.top : r.left, a1 = h ? r.bottom : r.right, b0 = h ? q.top : q.left, b1 = h ? q.bottom : q.right, sc = [Math.max(0, Math.max(a0, b0) - Math.min(a1, b1)), gap, Math.abs(a0 + a1 - b0 - b1)];
        if (!bs || sc[0] < bs[0] - 1 || (Math.abs(sc[0] - bs[0]) <= 1 && (sc[1] < bs[1] - 1 || (Math.abs(sc[1] - bs[1]) <= 1 && sc[2] < bs[2])))) { bs = sc; best = x.id; }
      });
      return best;
    }
    /* the divider at a slot's edge, as a path of a/b from the root */
    function dividerAt(n, id, dir) {
      if (!n.axis) return null; var inA = leaves(n.a).some(function (x) { return x.id === id; }), c = dividerAt(inA ? n.a : n.b, id, dir); if (c !== null) return (inA ? 'a' : 'b') + c;
      return n.axis === (dir === 'left' || dir === 'right' ? 'h' : 'v') && inA === (dir === 'right' || dir === 'down') ? '' : null;
    }
    function splitAt(path) { return path.split('').reduce(function (n, k) { return n[k]; }, S.tree); }
    function minSize(n, axis) { if (!n.axis) return axis === 'h' ? 200 : 110; var a = minSize(n.a, axis), b = minSize(n.b, axis); return n.axis === axis ? 6 + Math.max(a / n.ratio, b / (1 - n.ratio)) : Math.max(a, b); }
    /* moves a divider without a full render, so a drag keeps its pointer */
    function moveDivider(path, ratio) {
      var n = splitAt(path), box = el.querySelector('.zw-split[data-path="' + path + '"]'); if (!box) return false;
      var len = (n.axis === 'h' ? box.clientWidth : box.clientHeight) - 6, lo = Math.min(n.ratio, minSize(n.a, n.axis) / len), hi = Math.max(n.ratio, 1 - minSize(n.b, n.axis) / len), r = Math.max(lo, Math.min(hi, ratio));
      if (Math.abs(r - n.ratio) < 0.0005) return false; n.ratio = r; box.children[0].style.flexGrow = r * 1000; box.children[2].style.flexGrow = (1 - r) * 1000; return true;
    }
    function pushEdge(dir, px) { var path = dividerAt(S.tree, S.focus, dir); if (path === null) return null; var n = splitAt(path), box = el.querySelector('.zw-split[data-path="' + path + '"]'), len = (n.axis === 'h' ? box.clientWidth : box.clientHeight) - 6; moveDivider(path, n.ratio + (dir === 'left' || dir === 'up' ? -px : px) / len); return path; }
    function panelChoices() {
      return Object.keys(S.configs).map(function (c) { return { label: c, sub: 'Collection', icon: 'coll', kind: 'collection', config: c }; }).concat([{ label: 'New collection', sub: 'Collection', icon: 'plus', kind: 'collection' }, { label: 'Inspector', sub: 'The selected item', icon: 'inspect', kind: 'inspector' }, { label: 'Conversation', sub: 'An agent', icon: 'chat', kind: 'conversation' }, { label: 'Shepherd', sub: 'Gets stalled tasks moving', icon: 'shepherd', kind: 'shepherd' }, { label: 'Resolve blockers', sub: 'What waits for you', icon: 'unblock', kind: 'blockers' }, { label: 'Activity', sub: 'What you did', icon: 'history', kind: 'activity' }, { label: 'Log', sub: 'Errors, warnings and more', icon: 'list', kind: 'log' }, { label: 'Incidents', sub: 'Failures that hold tasks', icon: 'alert', kind: 'incidents' }, { label: 'Keys', sub: 'What works now', icon: 'keyboard', kind: 'keys' }]);
    }
    function slotName(id) { var s = slotOf(id); if (!s || !s.panel) return 'Empty slot'; var k = s.panel.kind; return k === 'collection' ? (s.panel.config || '<unsaved>') : k === 'inspector' && byId(shownIn(s)) ? 'Inspector · ' + titleOf(byId(shownIn(s))) : KIND[k][1]; }
    function layoutCommands() {
      var many = leaves(S.tree).length > 1;
      var spans = S.focus === 'float' ? [] : [['right', 'Span Right'], ['left', 'Span Left'], ['down', 'Span Down'], ['up', 'Span Up']].filter(function (d) { return spanned(S.tree, S.focus, d[0]); }).map(function (d) { return [d[1], '', function () { spanSlot(d[0]); }]; });
      return [['Split Right', '', function () { splitSlot('h'); }], ['Split Below', '', function () { splitSlot('v'); }]].concat(spans).concat([['Set Panel…', '⌘P', function () { openPalette('', 'panel'); }]]).concat(FOLLOWS[kindOf(S.focus)] ? [['Follow…', '⌘⌥P', function () { var id = S.focus; render(); followMenu(id); }]] : []).concat(many ? [['Resize Slot…', '⌘⌥⇧ arrows', function () { openPalette('', 'resize'); }], ['Remove Slot', '', function () { removeSlot(); }]] : []);
    }
    function viewCommands() { return [['New View…', function () { openPalette('', 'newview'); }], ['Rename View…', function () { openPalette(S.viewName, 'renameview'); }]].concat(Object.keys(S.views).length > 1 ? [['Delete View', deleteView]] : []); }
    function renderNode(n, path) {
      if (!n.axis) return renderSlot(n);
      var side = function (c, r, k) { return '<div class="zw-side" style="flex:' + (r * 1000) + ' 1 0">' + renderNode(c, path + k) + '</div>'; };
      return '<div class="zw-split ' + n.axis + '" data-path="' + path + '">' + side(n.a, n.ratio, 'a') + '<div class="zw-div" data-div="' + path + '" role="separator" aria-orientation="' + (n.axis === 'h' ? 'vertical' : 'horizontal') + '"></div>' + side(n.b, 1 - n.ratio, 'b') + '</div>';
    }
    function renderSlot(s) {
      var k = s.panel ? s.panel.kind : 'empty'; bind(s.id);
      return k === 'collection' ? renderCollection(s) : k === 'inspector' ? renderInspector(s) : k === 'conversation' ? renderChat(s) : k === 'keys' ? renderKeysSlot(s) : k === 'activity' ? renderActivity(s) : k === 'log' ? renderLog(s) : k === 'incidents' ? renderIncidents(s) : k === 'shepherd' ? renderShepherd(s) : k === 'blockers' ? renderBlockers(s) : renderEmptySlot(s);
    }
    function slotOpen(s, cls) { return '<div class="zw-slot' + (S.surface === 'view' && S.focus === s.id ? ' focused' : '') + (S.menu && S.menu.items && (S.menu.items[S.menu.i] || {}).slot === s.id ? ' aim' : '') + (cls ? ' ' + cls : '') + '" data-act="focus" data-slot="' + s.id + '">'; }
    function ago(t) { var m = Math.floor((Date.now() - t) / 60000); return m < 1 ? 'now' : m < 60 ? m + 'm' : Math.floor(m / 60) + 'h'; }
    function histRows() { return S.hist.slice().reverse(); }
    function renderActivity(s) {
      var F = S.surface === 'view' && S.focus === s.id, rows = histRows(); if (!rows.some(function (h) { return h.id === S.histId; })) S.histId = rows.length ? rows[0].id : null;
      return slotOpen(s) + '<div class="zw-slot-head">' + slotTitle('activity', 'Activity') + '<span class="sp"></span></div><div class="zw-slot-body" style="gap:2px">' + (rows.map(function (h) {
        var gone = S.hist.indexOf(h) >= S.pos, cur = h.id === S.histId;
        return '<div class="z-row' + (cur ? ' cur' : '') + (gone ? ' undone' : '') + '" data-act="hist" data-arg="' + h.id + '"><span class="ttl" title="' + esc(h.label) + '">' + esc(h.label) + '</span>' + (h.out ? '<span class="z-ter z-sm">Can’t undo</span>' : gone ? '<span class="z-sm">Undone</span>' : '') +
          (cur && !h.out ? Button({ label: gone ? 'Redo to here' : 'Undo to here', size: 'sm', act: 'histgo', arg: h.id, hint: F ? '↵' : '' }) : '') + '<span class="z-ter z-sm" style="width:28px;text-align:right">' + ago(h.t) + '</span></div>';
      }).join('') || '<div class="z-sec" style="padding:24px;text-align:center">What you do appears here, newest first</div>') + '</div></div>';
    }
    /* ---------- the log (doc/redesign/status-bar.md, REQ-LOG-01) ---------- */
    var LOG = [
      ['15:42:10', 'Error', 'Daemon', 'Could not read the pull request of ENG-412. GitHub answered 502.', 'Could not read the pull request of ENG-412. GitHub answered 502.\nTried 3 times; the next try is in 2 minutes.'],
      ['15:41:58', 'Info', 'App', 'Saved the view Workbench'],
      ['15:41:31', 'Warning', 'Tools', '[tod-cli] Ignored the option --colour: obligations list does not read it'],
      ['15:40:02', 'Info', 'Daemon', 'Resumed the run of ENG-398'],
      ['15:38:47', 'Error', 'App', 'Could not save the settings. The disk is full.'],
      ['15:38:45', 'Warning', 'Daemon', 'The review of ENG-377 has waited 40 minutes'],
      ['15:37:12', 'Info', 'App', 'tod ZGX started'],
      ['15:37:11', 'Info', 'Daemon', 'Listening for the app']
    ];
    function logRows() { var L = S.log, q = L.q.trim().toLowerCase(); return LOG.map(function (r, i) { return { i: i, r: r }; }).filter(function (x) { var r = x.r; return (L.level === 'All' || r[1] === 'Error' || (L.level === 'Warnings' && r[1] === 'Warning')) && (L.source === 'All' || L.source === r[2]) && (!q || (r[4] || r[3]).toLowerCase().indexOf(q) >= 0); }); }
    function logLabel() { if (S.log.seen) return 'Log'; var n = function (k) { return LOG.filter(function (r) { return r[1] === k; }).length; }; return n('Error') + ' errors, ' + n('Warning') + ' warnings'; }
    function renderLog(s) {
      var L = S.log, rows = logRows(), cur = rows.filter(function (x) { return x.i === L.cur; })[0];
      var seg = function (key, opts) { return '<div class="zs-seg" role="radiogroup" aria-label="' + key + '">' + opts.map(function (o) { return '<button class="zs-opt zw-log-opt' + (L[key] === o ? ' on' : '') + '" role="radio" aria-checked="' + (L[key] === o) + '" data-act="logset" data-arg="' + key + '|' + o + '">' + o + '</button>'; }).join('') + '</div>'; };
      return slotOpen(s) + '<div class="zw-slot-head">' + slotTitle('log', 'Log') + '<span class="z-ter z-sm">' + rows.length + (rows.length === 1 ? ' entry' : ' entries') + '</span><span class="sp"></span></div>' +
        '<div class="zw-log-bar">' + seg('level', ['All', 'Warnings', 'Errors']) + seg('source', ['All', 'App', 'Daemon', 'Tools']) + '<input id="zw-log-q" class="z-int" placeholder="Search" aria-label="Search the log" autocomplete="off" spellcheck="false" value="' + esc(L.q) + '">' + Button({ label: 'Report a problem…', size: 'sm', act: 'report', arg: 'open' }) + '</div>' +
        '<div class="zw-slot-body" style="gap:0">' + (rows.map(function (x) { var r = x.r; return '<div class="z-row zw-log-row' + (x.i === L.cur ? ' cur' : '') + '" data-act="logrow" data-arg="' + x.i + '"><span class="z-ter z-sm">' + r[0] + '</span><span class="z-sm lv ' + r[1].toLowerCase() + '">' + r[1] + '</span><span class="z-ter z-sm src">' + r[2] + '</span><span class="ttl">' + esc(r[3]) + '</span></div>'; }).join('') || '<div class="z-sec" style="padding:12px">No entries match.</div>') + '</div>' +
        (cur ? '<div class="zw-log-det"><div style="display:flex;align-items:center;gap:8px"><span class="z-sec z-sm">' + cur.r[1] + ' · ' + cur.r[0] + ' · ' + cur.r[2] + '</span><span class="sp" style="flex:1"></span>' + Button({ label: 'Copy', size: 'sm', act: 'toast', arg: 'Copied' }) + '</div><pre>' + esc(cur.r[4] || cur.r[3]) + '</pre></div>' : '') +
        '<div class="zw-log-foot">Read from log/tod.log, daemon/agentd.log, problems in ~/tod-data</div></div>';
    }
    function logStep(d) { var rows = logRows(), at = rows.findIndex(function (x) { return x.i === S.log.cur; }); if (rows.length) S.log.cur = rows[Math.max(0, Math.min(rows.length - 1, at < 0 ? 0 : at + d))].i; }
    /* ---------- open incidents (REQ-INCIDENT-01) ---------- */
    var INCIDENTS = [
      { id: 'linear', t: 'Linear is down', since: '10m ago', next: 'Tried again in 4m (failed twice)', err: 'Could not update the ticket. Linear answered 503.', parked: [['WORK-CACHE', 'Pull request'], ['WORK-DEDUPE', 'Review']] },
      { id: 'bot', t: 'The review bot is silent', since: '40m ago', next: 'Nothing waits on it', err: '', parked: [] }
    ];
    function incidentsOpen() { return INCIDENTS.filter(function (x) { return !S.incGone[x.id]; }); }
    function renderIncidents(s) {
      return slotOpen(s) + '<div class="zw-slot-head">' + slotTitle('incidents', 'Incidents') + '<span class="sp"></span></div><div class="zw-slot-body" style="gap:8px">' + (incidentsOpen().map(function (x) {
        return '<div class="z-card" style="display:flex;flex-direction:column;gap:6px"><div style="display:flex;align-items:center;gap:8px"><b style="flex:1">' + esc(x.t) + '</b>' + Button({ label: 'Dismiss', size: 'sm', act: 'incdismiss', arg: x.id }) + '</div><div class="z-sm z-sec">Since ' + x.since + '</div><div class="z-sm">' + esc(x.next) + '</div>' +
          (x.err ? '<div class="z-sm" style="user-select:text;color:var(--danger)">' + esc(x.err) + '</div>' : '') +
          (x.parked.length ? '<div class="z-label">Parked tasks</div>' + x.parked.map(function (p) { return '<div style="display:flex;gap:8px"><span class="z-link" data-act="inctask" data-arg="' + p[0] + '" style="flex:1">' + esc(titleOf(byId(p[0]))) + '</span><span class="z-ter z-sm">' + p[1] + '</span></div>'; }).join('') : '') + '</div>';
      }).join('') || '<div class="z-sec" style="padding:12px">No open incidents.</div>') + '</div></div>';
    }
    /* ---------- report a problem (REQ-REPORT-01) ---------- */
    var REPORT = 'tod 0.1.0\nBuild: 1f4f436f\nSystem: macOS 15.6 (aarch64)\n\nRecent warnings and errors, newest first:\n' + LOG.filter(function (r) { return r[1] !== 'Info'; }).map(function (r) { return r[0] + ' ' + r[1] + ' ' + r[2] + ' ' + (r[4] || r[3]); }).join('\n');
    function renderReport() {
      var R = S.report, bg = '<div class="zw-backdrop"></div><div class="zw-dialog zw-report" role="dialog" aria-label="Report a problem">';
      if (R.saved) return bg + '<div class="t">Report saved</div><div class="z-sm z-sec">Share it with whoever is helping. tod sent nothing.</div><div class="z-sm">~/Downloads/tod-problem-2026-12-22-101500.md</div>' + (R.pic ? '<div class="z-sm">~/Downloads/tod-problem-2026-12-22-101500.png</div>' : '') + '<div class="acts">' + Button({ label: 'Done', size: 'sm', act: 'report', arg: 'close' }) + '</div></div>';
      return bg + '<div class="t">Report a problem</div><div class="z-sm z-sec">This saves a file for you to share. tod sends nothing.</div>' +
        '<label class="z-label" for="zw-report-what">What went wrong</label><textarea id="zw-report-what" rows="4"></textarea>' +
        '<label class="z-label" for="zw-report-added">What tod adds: change or remove anything you would rather not share</label><textarea id="zw-report-added" rows="9">' + esc(REPORT) + '</textarea>' +
        '<label class="z-sm"><input type="checkbox" id="zw-report-pic"> Include a picture of this window, taken when you opened this</label>' +
        '<label class="z-label" for="zw-report-path">Save as</label><input id="zw-report-path" class="z-int" value="~/Downloads/tod-problem-2026-12-22-101500.md">' +
        '<div class="acts">' + Button({ label: 'Cancel', size: 'sm', act: 'report', arg: 'close' }) + Button({ label: 'Save report', size: 'sm', act: 'report', arg: 'save', hint: '⌘↵' }) + '</div></div>';
    }
    function reportAct(what) {
      if (what === 'save') { if (S.report.saved) return; S.report = { saved: true, pic: el.querySelector('#zw-report-pic').checked }; }
      else S.report = what === 'open' ? {} : null;
      render();
      if (S.report && !S.report.saved) el.querySelector('#zw-report-what').focus(); else el.focus();
    }
    function renderEmptySlot(s) {
      return slotOpen(s) + '<div class="zw-slot-head">' + slotTitle('empty', 'Empty slot') + '<span class="sp"></span>' + (leaves(S.tree).length > 1 ? Button({ icon: 'x', variant: 'ghost', size: 'sm icon', act: 'slotremove', arg: s.id, title: 'Remove slot' }) : '') + '</div><div class="zw-slot-body" style="gap:4px;align-items:flex-start;padding:12px"><div class="z-label">Empty slot</div>' +
        Button({ label: 'Set panel…  ⌘P', size: 'sm', act: 'slotpanel' }) + '</div></div>';
    }
    var MODELS = ['Claude Opus 5.5', 'Claude Sonnet 5.5', 'Codex'];
    var byId = function (id) { for (var i = 0; i < S.items.length; i++) if (S.items[i].id === id) return S.items[i]; return null; };
    var el = document.createElement('div'); el.className = 'zw'; el.tabIndex = 0; root.innerHTML = ''; root.appendChild(el);
    applyTheme();

    function toast(t) { var x = { t: t }; S.toasts.push(x); render(); setTimeout(function () { S.toasts = S.toasts.filter(function (y) { return y !== x; }); render(); }, 2200); }

    /* collection model */
    function results() {
      var list = S.items.filter(function (it) { return S.chips.every(function (c) { return c.kind !== 'filter' || matches(it, c); }); });
      var sort = S.chips.filter(function (c) { return c.kind === 'sort'; })[0];
      if (sort) list.sort(function (a, b) {
        var r = sort.f === 'Agent cost' ? (a.cost || 0) - (b.cost || 0) : String(sort.f === 'Name' ? a.title : fieldVal(a, sort.f)).localeCompare(String(sort.f === 'Name' ? b.title : fieldVal(b, sort.f)));
        return sort.dir === 'desc' ? -r : r;
      });
      return list;
    }
    function showFields() { var s = S.chips.filter(function (c) { return c.kind === 'show'; })[0]; return s ? s.fields : ['Phase']; }
    function visibleRows() {
      var list = results(), rows = [];
      var g = S.chips.filter(function (c) { return c.kind === 'group'; })[0];
      var nestChip = S.chips.filter(function (c) { return c.kind === 'nest'; })[0], nest = !!nestChip;
      // Nest by Part of follows the outline; any other label is a relationship read from the item's own end.
      function parentsOf(it) { return nestChip.f && nestChip.f !== 'Part of' ? (it.rel[nestChip.f] || []) : (it.rel['Part of'] || it.rel['Owned by'] || it.rel['Exercises'] || it.rel['Implements'] || []); }
      function pushItems(items, key) {
        if (!nest) { items.forEach(function (it) { rows.push({ kind: 'item', id: it.id, item: it, group: key, depth: 0 }); }); return; }
        var ids = items.map(function (i) { return i.id; });
        var roots = items.filter(function (it) { var p = parentsOf(it).filter(function (x) { return ids.indexOf(x) >= 0; }); return !p.length; });
        var seen = {};
        (function walk(level, depth) {
          level.forEach(function (it) {
            if (seen[it.id]) return; seen[it.id] = 1;
            rows.push({ kind: 'item', id: it.id, item: it, group: key, depth: depth });
            if (S.collapsed['n:' + it.id]) return;
            var kids = items.filter(function (k) { return parentsOf(k).indexOf(it.id) >= 0; });
            walk(kids, depth + 1);
          });
        })(roots, 0);
      }
      if (!g) { pushItems(list, null); return rows; }
      var groups = {}, order = [];
      list.forEach(function (it) { var k = fieldVal(it, g.f === 'Name' ? 'Type' : g.f) || 'No value'; if (!groups[k]) { groups[k] = []; order.push(k); } groups[k].push(it); });
      order.forEach(function (k) {
        rows.push({ kind: 'group', id: 'g:' + k, label: k, count: groups[k].length });
        if (!S.collapsed['g:' + k]) pushItems(groups[k], k);
      });
      return rows;
    }
    function markedCount() { return Object.keys(S.marks).filter(function (k) { return S.marks[k]; }).length; }
    function saveConfig() {
      if (S.configName) S.configs[S.configName] = clone(S.chips);
    }

    /* ---------- render ---------- */
    function renderBar() {
      var set = S.surface === 'settings';
      return '<div class="zw-bar"><div class="zw-lights"><i></i><i></i><i></i></div>' +
        '<button class="zw-tab zw-view" data-act="viewmenu" aria-haspopup="menu" title="Switch view (⌘⌥V)">' + esc(S.viewName) + icon('chevD', 'z-ter') + '</button>' +
        (set ? '' : Button({ icon: 'split', variant: 'ghost', size: 'sm icon', act: 'layoutmenu', title: 'Layout: split, span, resize or remove the focused slot (⌘⌥L)' })) +
        '<button class="zw-search" data-act="palette" title="Find items, collections and commands">' + icon('search') + '<span>Search</span><span class="z-kbd">⌘K</span></button>' +
        Button({ icon: 'gear', variant: set ? 'secondary' : 'ghost', size: 'sm icon', act: 'settings', title: set ? 'Close settings (Esc)' : 'Settings (⌘,)' }) +
        Button({ label: '?', variant: 'ghost', size: 'sm icon', act: 'help', title: 'Keyboard reference (F1)' }) + '</div>';
    }
    /* a column applies to an item type when any item of that type has the field */
    function fieldApplies(f, type) { return S.items.some(function (it) { return it.type === type && fieldVal(it, f) !== ''; }); }
    function colsFor(types, f) { return f.filter(function (x) { return types.some(function (t) { return fieldApplies(x, t); }); }); }
    /* column headers sit only over the rows they apply to (CON-VISUAL-05) */
    function columnPlan(rows, f) {
      var types = [], byGroup = {}, mixed = false;
      results().forEach(function (it) { if (types.indexOf(it.type) < 0) types.push(it.type); });
      var cur = null;
      rows.forEach(function (r) {
        if (r.kind === 'group') { cur = r.id; byGroup[cur] = byGroup[cur] || []; return; }
        if (cur) { var g = byGroup[cur]; if (g.indexOf(r.item.type) < 0) g.push(r.item.type); if (g.length > 1) mixed = true; }
      });
      var grouped = rows.some(function (r) { return r.kind === 'group'; });
      if (types.length > 1 && grouped && !mixed) {
        var per = {};
        Object.keys(byGroup).forEach(function (gid) { per[gid] = colsFor(byGroup[gid], f); });
        rows.forEach(function (r) { if (r.kind === 'group' && !per[r.id]) { var t = results().filter(function (it) { return 'g:' + (fieldVal(it, groupField()) || 'No value') === r.id; }).map(function (it) { return it.type; }); per[r.id] = colsFor(t.filter(function (x, i) { return t.indexOf(x) === i; }), f); } });
        return { mode: 'group', per: per };
      }
      return { mode: 'top', cols: colsFor(types, f) };
    }
    function groupField() { var g = S.chips.filter(function (c) { return c.kind === 'group'; })[0]; return g ? (g.f === 'Name' ? 'Type' : g.f) : null; }
    function colLabels(cols) { return cols.map(function (x) { return '<span class="fld" style="width:' + (FIELD_W[x] || 80) + 'px">' + esc(x) + '</span>'; }).join(''); }
    function renderCollection(s) {
      var F = S.surface === 'view' && S.focus === s.id;
      var rows = visibleRows(), f = showFields(), mc = markedCount(), n = results().length, plan = columnPlan(rows, f), gcols = null;
      var head = '<div class="zw-slot-head">' + slotKind('collection') + '<span class="cfg" data-act="strip" title="Edit collection (/)">' + icon(S.stripOpen ? 'chevD' : 'chevR', 'z-ter') + esc(S.configName || '<unsaved>') + '</span>' +
        '<span class="z-ter z-sm" title="Criteria in the collection config (/)">' + S.chips.length + (S.chips.length === 1 ? ' chip' : ' chips') + ' ·</span><span class="z-ter z-sm" title="Items in this collection">' + n + (n === 1 ? ' item' : ' items') + '</span>' + '<span class="sp"></span>' +
        Button({ icon: 'more', variant: 'ghost', size: 'sm icon', act: 'panelmenu', title: 'Panel menu' }) + '</div>';
      var strip = '';
      if (S.stripOpen) {
        var chips = S.chips.map(function (c, i) {
          if (S.chipEdit && S.chipEdit.idx === i) return '<input class="z-chip-input" id="zw-chip-in" value="' + esc(S.chipEdit.text) + '">';
          return chipHtml(c, F && S.chipSel === i && !S.chipEdit, i);
        }).join('');
        if (S.chipEdit && S.chipEdit.idx === S.chips.length) chips += '<input class="z-chip-input" id="zw-chip-in" value="' + esc(S.chipEdit.text) + '" placeholder="Tag is Design, Group by Phase, Show …">';
        strip = '<div style="position:relative"><div class="z-strip' + (F ? ' focused' : '') + '">' + chips + '<span class="add">' + Button({ icon: S.chipEdit ? 'slash' : 'plus', variant: 'ghost', size: 'sm icon', act: S.chipEdit ? 'chipcancel' : 'chipnew', title: S.chipEdit ? 'Cancel config edit (Esc)' : 'Add criterion (Space)' }) + '</span></div>' + renderSuggest() + '</div>';
      }
      var body = rows.length ? rows.map(function (r) {
        if (r.kind === 'group') { gcols = plan.mode === 'group' ? plan.per[r.id] : null; return '<div class="z-group' + (S.cursor === r.id ? ' cur' : '') + '" data-act="row" data-arg="' + esc(r.id) + '">' + icon(S.collapsed[r.id] ? 'chevR' : 'chevD') + esc(r.label) + ' <span class="n">' + r.count + '</span>' + (gcols && gcols.length && !S.collapsed[r.id] ? '<span class="sp"></span>' + colLabels(gcols) : '') + '</div>'; }
        var rf = plan.mode === 'group' ? (gcols || []) : plan.cols;
        return CollectionRow({ item: r.item, cur: S.cursor === r.id, marked: !!S.marks[r.id], fields: rf, depth: r.depth, id: true, chat: chatState(r.id) });
      }).join('') : '<div class="z-sec" style="text-align:center;padding:32px">No matches<div style="margin-top:8px">' + Button({ label: 'Edit filters', size: 'sm', act: 'strip' }) + '</div></div>';
      return slotOpen(s) + head +
        '<div class="zw-slot-body z-pane' + (F && !S.stripOpen ? ' focused' : '') + '" style="gap:2px">' + strip +
        (plan.mode === 'top' && (plan.cols.length || mc) ? '<div class="zw-counts z-ter z-sm">' + (mc ? '<span style="color:var(--accent)">' + mc + ' marked</span>' : '') + '<span style="flex:1"></span>' + plan.cols.map(function (x) { return '<span style="width:' + (FIELD_W[x] || 80) + 'px;text-align:right">' + esc(x) + '</span>'; }).join('') + '</div>' : (mc ? '<div class="zw-counts z-ter z-sm"><span style="color:var(--accent)">' + mc + ' marked</span></div>' : '')) +
        body + '</div></div>';
    }
    function renderSuggest() {
      if (!S.chipEdit) return '';
      var list = suggestions();
      if (!list.length) return '';
      return '<div class="z-suggest" style="left:8px;top:100%;margin-top:4px">' + list.map(function (s, i) { return '<div class="it' + (i === S.sugI ? ' cur' : '') + '" data-act="suggest" data-arg="' + esc(s.text) + '" style="display:flex;align-items:center;height:28px;padding:0 8px;border-radius:6px;cursor:pointer;gap:6px;background:' + (i === S.sugI ? 'var(--selected)' : 'none') + '">' + hl(s.text, s.hits) + '</div>'; }).join('') + '</div>';
    }
    function suggestions() {
      var q = S.chipEdit ? S.chipEdit.text : '';
      return SUGGEST.map(function (t) { var m = fuzzy(q, t); return m ? { text: t, score: m.score, hits: m.hits } : null; }).filter(Boolean).sort(function (a, b) { return b.score - a.score; }).slice(0, 7);
    }
    function relLinks(ids) {
      return ids.map(function (id) { var it = byId(id); return it ? '<span class="z-link" data-act="inspect" data-arg="' + esc(id) + '">' + esc(titleOf(it)) + '</span>' : '<span class="z-badge">' + icon('tag') + esc(id) + '</span>'; }).join('<span class="z-ter">,</span> ');
    }
    function effectiveObligations(it) {
      var out = [];
      (it.rel['Owns'] || []).forEach(function (id) { out.push({ id: id, src: 'Direct' }); });
      (it.rel['Exercises'] || it.rel['Implements'] || it.rel['Verifies'] || []).forEach(function (id) { var x = byId(id); if (x && x.type === 'Requirement') out.push({ id: id, src: 'Linked requirement' }); });
      if ((it.tags || []).indexOf('Keyboard-first') >= 0) out.push({ id: 'CON-KEYBOARD-01', src: 'Tag Keyboard-first' });
      return out;
    }

    /* a task's own obligations, plan steps and review findings: one cursor over all three, what can be done
       under the row it is on (doc/redesign/panel-types.md, "A task's work in the inspector") */
    var WORK = {
      'WORK-DEDUPE': {
        ob: [
          { id: 'o1', g: 'Requirements', text: 'Two suppliers with the same tax number are offered as one company.', chips: ['Verified', 'yours'] },
          { id: 'o2', g: 'Requirements', text: 'Merging keeps every part, price and order of both.', chips: ['Failed'], bad: 1, why: 'Evidence: orders placed before 2024 stay on the merged-away supplier.', agent: 1 },
          { id: 'o3', g: 'Constraints', text: 'A merge can be reversed for 30 days.', chips: ['Not verified', 'approved'] }
        ],
        st: [
          { id: 's1', text: 'Find candidates by tax number, then by name and address.', st: 'Verified' },
          { id: 's2', text: 'Move parts, prices and orders in one transaction.', st: 'Failed', bad: 1 },
          { id: 's3', text: 'Keep the merged-away row and its links for 30 days.', st: 'Done' }
        ],
        fi: [
          { id: 'f1', text: 'The merge locks the whole orders table.', at: 'src/suppliers/merge.rs:118', st: 'Open', sc: ['major', 'high impact', 'involved'] },
          { id: 'f2', text: 'The name comparison is written twice.', at: 'src/suppliers/match.rs:40', st: 'Left', sc: ['minor', 'low impact', 'simple'] }
        ],
        cov: [['Correctness', '1 finding'], ['Data and migrations', 'nothing found'], ['Saturation pass', 'not recorded', 1]]
      }
    };
    function workSection(it) {
      var w = WORK[it.id]; if (!w) return '';
      var acts = function (list) { return '<div style="display:flex;gap:4px;flex-wrap:wrap;margin-top:4px">' + list.map(function (a) { return Button({ label: a[0], size: 'sm', hint: a[1], act: 'toast', arg: a[2] }); }).join('') + '</div>'; };
      var edit = [['Edit', '↵', 'Edits the text in place; ⌘Z undoes the save'], ['Add below', 'N', 'Opens an empty row below this one'], ['Move up', '⌥↑', 'Moved up'], ['Move down', '⌥↓', 'Moved down'], ['Delete', '⌫', 'Deleted; ⌘Z brings it back']];
      var rowOf = function (r, chips, more) {
        var on = S.workCur === it.id + r.id;
        return '<div class="zi-work' + (on ? ' on' : '') + '" data-act="workcur" data-arg="' + it.id + r.id + '"><div>' + esc(r.text) + '</div>' + (r.at ? '<div class="z-sm z-ter z-mono">' + esc(r.at) + '</div>' : '') + '<div style="display:flex;gap:4px;flex-wrap:wrap">' + chips + '</div>' + (r.g ? designOf(it.id + r.id, on) : '') + (on ? more : '') + '</div>';
      };
      var head = function (t, add) { return '<div class="zi-sec z-label">' + t + '<span style="flex:1"></span>' + (add ? '<span class="z-link" data-act="toast" data-arg="Opens an empty row at the end">Add</span>' : '') + '</div>'; };
      var g = '', done = w.st.filter(function (r) { return !r.bad; }).length;
      return head('Obligations (' + w.ob.length + ')', 1) + w.ob.map(function (r) {
        var h = r.g !== g ? '<div class="z-sm z-sec">' + r.g + '</div>' : ''; g = r.g;
        return h + rowOf(r, r.chips.map(function (c, i) { return Badge({ label: c, tone: r.bad && !i ? 'danger' : '' }); }).join(''), (r.why ? '<div class="z-sm z-sec">' + esc(r.why) + '</div>' : '') + acts(r.agent ? edit.slice(0, 1).concat([['Approve', 'P', 'Approved: agents may no longer change it']], edit.slice(1)) : edit));
      }).join('') +
        head('Plan steps (' + done + ' of ' + w.st.length + ' done)', 1) + w.st.map(function (r, i) { return rowOf({ id: r.id, text: (i + 1) + '. ' + r.text }, Badge({ label: r.st, tone: r.bad ? 'danger' : '' }), acts([['Status', 'S', 'Offers the statuses, chosen with 1–9']].concat(edit))); }).join('') +
        head('Review findings (' + w.fi.filter(function (r) { return r.st === 'Open'; }).length + ' open of ' + w.fi.length + ')') + w.fi.map(function (r) {
          return rowOf(r, Badge({ label: r.st, tone: r.st === 'Open' ? 'accent' : '' }) + r.sc.map(function (c) { return Badge({ label: c }); }).join(''),
            acts([['Status', 'S', r.st === 'Left' ? 'Reopen it: it then has to be fixed' : 'Out of scope, or declined']].concat([['Importance', 'I'], ['Impact', 'X'], ['Complexity', 'C']].map(function (a) { return [a[0], a[1], 'Next ' + a[0].toLowerCase()]; }))));
        }).join('') +
        '<div class="z-sm z-sec">Latest review: what it covered</div>' + w.cov.map(function (c) { return '<div class="z-sm" style="display:flex;gap:8px;padding:0 8px"><span class="z-sec" style="width:150px">' + c[0] + '</span><span' + (c[2] ? ' style="color:var(--danger)"' : ' class="z-ter"') + '>' + c[1] + '</span></div>'; }).join('');
    }

    /* REQ-PRODUCT-02: a task chooses which obligations of a product item it implements (doc/redesign/product-definitions.md).
       Each obligation keeps revisions; "ver" is the newest revision a passing verdict checked, "prev" the wording then. */
    var PRODUCT = {
      'C-QUERY': [
        { id: 'REQ-QUERY-01', title: 'Compose and reuse a query', rev: 3, ver: 2, prev: 'Combine text, type, tags, typed dates and numbers, and relationship criteria.', text: 'Combine text, type, tags, typed dates and numbers, and relationship criteria. A named config keeps query and arrangement.' },
        { id: 'REQ-QUERY-02', title: 'Suggest as you type', rev: 1, ver: null, text: 'Each chip being edited offers suggestions that follow the caret, best match first.' },
        { id: 'REQ-QUERY-03', title: 'Explain an empty result', rev: 1, ver: null, text: 'A query with no matches says which chip removed the last items.' },
        { id: 'CON-KEYBOARD-01', title: 'Operate every component by keyboard', rev: 1, ver: 1, text: 'Core operations work from the keyboard. Focus is always visible.' }
      ]
    };
    function productOf(it) { return it && it.type === 'Task' ? [].concat.apply([], Object.keys(it.rel || {}).map(function (k) { return it.rel[k]; })).filter(function (id) { return PRODUCT[id]; })[0] || null : null; }
    function oblState(o) { return o.ver == null ? 'new' : o.rev > o.ver ? 'changed' : 'current'; }
    /* open tasks (not Done) that chose an obligation */
    function chosenBy(oid) { return S.items.filter(function (x) { return x.type === 'Task' && x.status !== 'Done' && (x.chosen || []).indexOf(oid) >= 0; }); }
    function wordDiff(a, b) {
      var x = a.split(/\s+/), y = b.split(/\s+/), n = x.length, m = y.length, L = [], i, j, out = [];
      for (i = 0; i <= n; i++) { L.push(new Array(m + 1).fill(0)); }
      for (i = n - 1; i >= 0; i--) for (j = m - 1; j >= 0; j--) L[i][j] = x[i] === y[j] ? L[i + 1][j + 1] + 1 : Math.max(L[i + 1][j], L[i][j + 1]);
      i = 0; j = 0;
      while (i < n && j < m) { if (x[i] === y[j]) { out.push(esc(x[i])); i++; j++; } else if (L[i + 1][j] >= L[i][j + 1]) { out.push('<del>' + esc(x[i]) + '</del>'); i++; } else { out.push('<ins>' + esc(y[j]) + '</ins>'); j++; } }
      while (i < n) out.push('<del>' + esc(x[i++]) + '</del>'); while (j < m) out.push('<ins>' + esc(y[j++]) + '</ins>');
      return out.join(' ');
    }
    /* the picker on a task: leads with what is new or changed; current ones collapsed */
    function implSection(it) {
      var pid = productOf(it); if (!pid) return '';
      var prod = byId(pid), os = PRODUCT[pid], chosen = it.chosen || [], F = S.surface === 'view' && kindOf(S.focus) === 'inspector';
      var row = function (o) {
        var on = chosen.indexOf(o.id) >= 0, st = oblState(o);
        return '<div class="zi-pick' + (on ? ' on' : '') + '" role="button" data-act="impl" data-arg="' + o.id + '"><span class="ck">' + (on ? icon('check') : '') + '</span><span style="flex:1;min-width:0"><span>' + esc(o.title) + '</span> <span class="z-ter z-sm z-mono">' + o.id + ' · rev ' + o.rev + '</span>' +
          '<div class="z-sm z-sec">' + (st === 'changed' ? wordDiff(o.prev, o.text) : esc(o.text)) + '</div></span></div>';
      };
      var group = function (label, tone, list) { return list.length ? '<div class="z-sm" style="display:flex;gap:6px;align-items:center;margin-top:6px">' + Badge({ label: label, tone: tone }) + '<span class="z-ter">' + list.length + '</span></div>' + list.map(row).join('') : ''; };
      var nw = os.filter(function (o) { return oblState(o) === 'new'; }), ch = os.filter(function (o) { return oblState(o) === 'changed'; }), cu = os.filter(function (o) { return oblState(o) === 'current'; });
      return '<div class="zi-sec z-label">Implements · ' + esc(titleOf(prod)) + '</div><div class="z-card zi-impl">' +
        '<div class="z-sm z-sec">This task takes none of the product’s obligations on its own. Choose what it will cover.</div>' +
        '<div style="display:flex;gap:6px;align-items:center;margin:6px 0">' + Button({ label: 'Take the change set', size: 'sm', variant: 'accent', act: 'impltake', hint: F ? 'T' : '' }) + '<span class="z-ter z-sm">' + chosen.length + ' chosen</span></div>' +
        group('Not implemented', 'warning', nw) + group('Changed', 'info', ch) +
        (cu.length ? '<div class="z-sm" style="display:flex;gap:6px;align-items:center;margin-top:6px"><span class="z-link" data-act="implcur">' + (S.implCur ? 'Hide' : 'Show') + ' current</span><span class="z-ter">' + cu.length + ' · for deliberate rework</span></div>' + (S.implCur ? cu.map(row).join('') : '') : '') + '</div>';
    }
    /* on the product item: each obligation's standing, who chose it, and what no open task has chosen */
    /* Out-of-scope work an agent found: never a request, so it never makes the task wait. */
    var SUGGESTED = { title: 'Show the cost field in exported queries', body: 'The export drops it: see <span class="z-link z-mono" data-act="toast" data-arg="Opens src/export.rs at line 42 in this task’s directory">src/export.rs:42</span>.', dup: ['ENG-204', 'Exported queries lose fields'] };
    function suggestSection(it) {
      if (['WORK-QUERY-PROTOTYPE', 'WORK-CHIPS'].indexOf(it.id) < 0) return '';
      var done = (S.suggested || {})[it.id];
      if (done) return '<div class="zi-sec z-label">Suggestions</div><div class="z-sm z-ter">' + (done === 'accept' ? 'Accepted as ENG-231: ' : 'Dismissed: ') + SUGGESTED.title + '</div>';
      return '<div class="zi-sec z-label">Suggestions: out of scope, take them up or not</div><div class="z-card"><div>' + SUGGESTED.title + '</div><div class="z-sm z-sec">' + SUGGESTED.body + '</div>' +
        '<div class="z-sm z-ter">Possible duplicates</div><div class="z-sm z-sec"><span class="z-link">' + SUGGESTED.dup[0] + '</span> looks like this: ' + SUGGESTED.dup[1] + '</div>' +
        '<div style="display:flex;gap:6px;margin-top:6px">' + Button({ label: 'Accept', size: 'sm', act: 'takeup', arg: 'accept:' + it.id }) + Button({ label: 'Dismiss', size: 'sm', act: 'takeup', arg: 'dismiss:' + it.id }) + '</div></div>';
    }
    /* REQ-PULLS-01/02: where each pull request stands; a choice is sent only after Update pull request… is confirmed. */
    var PULLS = {
      'WORK-RETRY': { repo: 'acme/app', num: 412, title: 'Review retry policy', lines: [['!', 'Readiness', 'Waiting on the review bot'], ['✓', 'Checks', '14 passed'], ['✓', 'Threads', 'No open review thread'], ['', 'Review bot', 'greptile has not reviewed this commit (an earlier one scored 3, needs 4)'], ['✓', 'tod’s review', 'Clean at 4f35a61f'], ['', 'People', 'Nobody asked to review']], left: 'greptile has not reviewed this commit' },
      'WORK-LEDGER': { repo: 'acme/ledger', num: 88, title: 'Export totals match the ledger', lines: [['✓', 'Readiness', 'Ready to open and assign'], ['✓', 'Checks', '9 passed'], ['✓', 'Threads', 'No open review thread'], ['✓', 'tod’s review', 'Clean at 1f4f436f'], ['', 'People', 'Nobody asked to review']], left: '' }
    };
    function pullOf(id) { S.pulls = S.pulls || {}; return S.pulls[id] || (S.pulls[id] = { now: { labels: [], state: 'Draft', who: '' }, want: {}, ask: false, said: '' }); }
    function pullSteps(p) {
      var w = p.want, out = [];
      if (w.labels) out.push('Set the labels to ' + (w.labels.join(', ') || 'none') + '.');
      if (w.state) out.push(w.state === 'Draft' ? 'Turn it back into a draft.' : 'Mark it ready for review. Everyone watching the repository is told.');
      if (w.who) out.push('Ask ' + w.who + ' to review it. GitHub notifies them, which can’t be undone.');
      return out;
    }
    function pullSection(it) {
      var d = PULLS[it.id]; if (!d) return '';
      var p = pullOf(it.id), v = Object.assign({}, p.now, p.want), steps = pullSteps(p);
      var field = function (name, part, value) { return '<div class="z-sm z-ter" style="margin-top:4px">' + name + '</div>' + Button({ label: value, size: 'sm', act: 'pull', arg: part + ':' + it.id }); };
      var out = '<div class="zi-sec z-label">Pull requests</div><div style="display:flex;gap:6px;flex-wrap:wrap">' + Button({ label: 'Check GitHub again', size: 'sm', act: 'toast', arg: 'Read from GitHub again' }) + Button({ label: 'From its branch', size: 'sm', act: 'toast', arg: 'Every pull request from the task’s branch, in each repository' }) + Button({ label: 'Every open one', size: 'sm', act: 'toast', arg: 'Every open pull request in its repositories' }) + '</div>' +
        '<div class="z-sm z-ter">The ones linked to the task. Read at 14:05</div><div class="z-sm z-ter">' + d.repo + '</div><div class="z-card">' +
        '<div style="display:flex;gap:8px"><span style="flex:1"><span class="z-link">#' + d.num + ' ' + esc(d.title) + '</span> · ' + (p.now.state === 'Draft' ? 'Draft' : 'Open') + '</span><span class="z-link z-sm">Copy link</span></div>' +
        d.lines.map(function (l) { return '<div class="z-sm" style="display:flex;gap:6px"><span style="width:10px;flex:none">' + l[0] + '</span><span class="z-ter" style="width:78px;flex:none">' + l[1] + '</span><span>' + l[2] + '</span></div>'; }).join('') +
        field('Labels', 'labels', v.labels.join(', ') || 'None') + field('State', 'state', v.state) + field('Reviewer', 'who', v.who || 'Nobody asked');
      if (p.said) out += '<div class="z-sm" style="margin-top:6px">' + p.said + '</div>';
      if (steps.length) out += '<div class="z-sm z-ter" style="margin:6px 0">Not sent to GitHub yet</div>' + Button({ label: 'Update pull request…', size: 'sm', act: 'pull', arg: 'ask:' + it.id });
      if (steps.length && p.ask) out += '<div class="z-card" style="margin-top:6px"><div>Update ' + d.repo + '#' + d.num + ' on GitHub?</div><div class="z-sm z-sec">' + steps.join('<br>') + '</div>' +
        (d.left && (p.want.state === 'Ready for review' || p.want.who) ? '<div class="z-sm" style="margin-top:6px">tod will refuse to ' + (p.want.state ? 'mark it ready' : 'ask for a review') + ' until this is clear. Outstanding when last read: ' + d.left + '</div>' : '') +
        '<div style="display:flex;gap:6px;margin-top:6px">' + Button({ label: 'Cancel', size: 'sm', act: 'pull', arg: 'cancel:' + it.id }) + Button({ label: 'Update on GitHub', size: 'sm', act: 'pull', arg: 'send:' + it.id }) + '</div></div>';
      return out + '</div>';
    }
    function pullAct(t, arg) {
      var part = arg.split(':')[0], id = arg.split(':')[1], p = pullOf(id), at = t.getBoundingClientRect();
      var want = function (key, value) { if (String(p.now[key]) === String(value)) delete p.want[key]; else p.want[key] = value; p.ask = false; p.said = ''; };
      var pick = function (title, items) { S.menu = { kind: 'pick', title: title, x: at.left, y: at.bottom + 4, i: 0, items: items }; };
      if (part === 'ask') p.ask = !p.ask;
      else if (part === 'cancel') p.ask = false;
      else if (part === 'send') {
        p.ask = false;
        if (PULLS[id].left && (p.want.state === 'Ready for review' || p.want.who)) { p.said = PULLS[id].repo + '#' + PULLS[id].num + ' can’t go to a person yet: ' + PULLS[id].left; return; }
        Object.assign(p.now, p.want); p.want = {}; note('Updated ' + PULLS[id].repo + '#' + PULLS[id].num); toast('Updated ' + PULLS[id].repo + '#' + PULLS[id].num);
      }
      else if (part === 'labels') { var now = p.want.labels || p.now.labels; pick('Labels', ['bug', 'docs', 'priority: high'].map(function (l) { var on = now.indexOf(l) >= 0; return { l: (on ? '✓ ' : '') + l, run: function () { want('labels', on ? now.filter(function (x) { return x !== l; }) : now.concat([l])); } }; })); }
      else if (part === 'state') pick('State', ['Draft', 'Ready for review'].map(function (l) { return { l: l, run: function () { want('state', l); } }; }));
      else if (part === 'who') pick('Reviewer', [['ann', 'ann (Ann) · suggested'], ['sam', 'sam (Sam)']].map(function (w) { return { l: w[1], run: function () { want('who', w[0]); } }; }));
    }
    var OPEN_WORK = [['Open a shell', 'Opened a shell in this task’s directory'], ['Open in Zed', 'Opened this task’s directory in Zed'], ['Continue in a terminal', 'Resumes the task’s agent session in the agent’s own CLI']];
    function productSection(it) {
      var os = PRODUCT[it.id]; if (!os) return '';
      var tone = { 'new': ['Not implemented', 'warning'], changed: ['Changed', 'info'], current: ['Current', 'success'] };
      var loose = os.filter(function (o) { return oblState(o) !== 'current' && !chosenBy(o.id).length; });
      return '<div class="zi-sec z-label">Product obligations</div>' + os.map(function (o) {
        var st = oblState(o), by = chosenBy(o.id);
        return '<div class="zi-ob">' + icon(o.id.indexOf('CON') === 0 ? 'con' : 'req', 'z-ter') + '<span style="flex:1"><span class="z-link" data-act="inspect" data-arg="' + o.id + '">' + esc(o.title) + '</span> <span class="z-ter z-sm z-mono">rev ' + o.rev + (o.ver != null ? ' · verified ' + o.ver : '') + '</span>' +
          (by.length ? '<div class="z-sm z-sec">Chosen by ' + by.map(function (t) { return '<span class="z-link" data-act="inspect" data-arg="' + t.id + '">' + esc(titleOf(t)) + '</span>'; }).join(', ') + '</div>' : '') + '</span>' + Badge({ label: tone[st][0], tone: tone[st][1] }) + '</div>';
      }).join('') +
        (loose.length ? '<div class="z-sm z-sec" style="margin-top:4px">Not chosen by any open task: ' + loose.map(function (o) { return esc(o.title); }).join(', ') + '</div>' : '<div class="z-sm z-sec" style="margin-top:4px">Every obligation that needs work is chosen by an open task.</div>');
    }
    function implSet(taskId, ids) { var t = byId(taskId); if (!t) return; t.chosen = ids; }
    function implAct(a, arg, slot) {
      var it = byId(shownIn(slotOf(slot || S.focus) || {})) || byId(S.inspect); if (!it || !productOf(it)) return false;
      var pid = productOf(it), cur = it.chosen || [];
      if (a === 'impl') { implSet(it.id, cur.indexOf(arg) >= 0 ? cur.filter(function (x) { return x !== arg; }) : cur.concat([arg])); }
      else if (a === 'impltake') { var need = PRODUCT[pid].filter(function (o) { return oblState(o) !== 'current'; }).map(function (o) { return o.id; }); hint = 'Took the change set for ' + titleOf(it); implSet(it.id, cur.concat(need.filter(function (x) { return cur.indexOf(x) < 0; }))); }
      else if (a === 'implcur') S.implCur = !S.implCur;
      return true;
    }
    /* REQ-UNDO-01: an undo that meets a later change asks (keep theirs / take mine / undo both); one that
       cannot reverse what a workflow run did outside tod says so and offers only to leave it or restore the rows. */
    var CONFLICTS = {
      newer: { title: 'Something changed since', detail: 'To undo “Renamed Query bar to Search bar”: “Renamed Search bar to Finder” came after it and has to be undone first.',
        since: ['agent:claude · 2 min ago · Renamed “Search bar” to “Finder”'], before: 'Query bar', after: 'Finder',
        choices: ['Keep theirs — skip this undo', 'Take mine — undo anyway, overwriting', 'Undo both'], results: ['Skipped the undo; “Finder” stays', 'Undid anyway: the name is “Query bar” again', 'Undid both: the name is “Query bar” again'] },
      external: { title: 'Part of this happened outside tod', detail: 'To undo “Started a workflow run”: it cannot reverse what the run already did outside tod. Step “Open pull request” (visit 2) was handed to an agent at 14:05 UTC; anything it pushed, posted or ran stays done.',
        since: [], before: 'No run on this task', after: 'The run stays as the database has it now; nothing outside tod changes either way.',
        choices: ['Leave the run as it is', 'Restore the database rows anyway'], results: ['Left the run as it is', 'Restored the database rows. The pull request the agent opened is still open'] }
    };
    function renderConflict() {
      var c = S.conflict, d = CONFLICTS[c.kind];
      return '<div class="zw-backdrop" data-act="cflcancel"></div><div class="zw-dialog zw-conflict" role="dialog" aria-label="' + esc(d.title) + '"><div class="t">' + esc(d.title) + '</div><div class="z-sm z-sec">' + esc(d.detail) + '</div>' +
        d.since.map(function (x) { return '<div class="z-sm">' + esc(x) + '</div>'; }).join('') +
        (d.before ? '<div class="z-sm z-ter">Before: ' + esc(d.before) + '</div><div class="z-sm z-ter">Now: ' + esc(d.after) + '</div>' : '') +
        '<div class="z-menu-inline">' + d.choices.concat(['Cancel']).map(function (ch, i) { return '<div class="it' + (i === c.i ? ' cur' : '') + '" data-act="cflchoose" data-arg="' + i + '"><span>' + esc(ch) + '</span><span class="sp"></span><span class="z-ter z-sm">' + (i + 1) + '</span></div>'; }).join('') + '</div>' +
        '<div class="z-ter z-sm">↑ ↓ or 1' + (d.choices.length > 1 ? '–' + d.choices.length : '') + ' choose · Enter · Esc keeps everything as it is</div></div>';
    }
    function cflChoose(i) {
      var c = S.conflict, d = CONFLICTS[c.kind]; S.conflict = null; el.focus();
      if (i < d.choices.length) { if (d.run) d.run(); toast(d.results[i]); } else toast('Nothing changed');
      render();
    }
    /* a task's runner actions: the inspector's split button, a row's menu and the palette
       all lead here; what removes something asks first, with the highlight on Cancel */
    var PLACES = [['Worktrees', 'this machine'], ['Dev container', 'api-dev'], ['Cloud sandboxes', 'cloud sandbox']];
    function runs(it) { return it.type === 'Task' && it.phase !== 'Released'; }
    function runnerOf(it) { return S.runs[it.id] || (S.runs[it.id] = { on: it.status === 'Working', place: 0, defer: '' }); }
    function runnerSay(it, text) { note(text + ' · ' + titleOf(it)); toast(text + ' · ' + titleOf(it)); }
    function runnerAsk(it, title, detail, impact, apply, done) {
      CONFLICTS.runner = { title: title, detail: titleOf(it), since: impact, before: '', after: '', choices: [apply], results: [detail], run: done };
      S.conflict = { kind: 'runner', i: 1 }; render(); el.focus();
    }
    function runnerDefault(it) { var r = runnerOf(it); return r.on ? { l: 'Stop now', run: function () { r.on = false; runnerSay(it, 'Stopped'); } } : { l: 'Resume', run: function () { r.on = true; runnerSay(it, 'Resumed'); } }; }
    function runnerItems(it, at) {
      var r = runnerOf(it), stop = r.on ? ['Its run is stopped first.'] : [];
      return [runnerDefault(it),
        { l: 'Check now', run: function () { runnerSay(it, 'Checked: the gate is not clear yet'); } },
        { l: 'Migrate to…', run: function () { S.menu = { kind: 'pick', title: 'Migrate to', x: at.x, y: at.y, i: r.place ? 0 : 1, items: PLACES.map(function (pl, i) { return { l: pl[0], sub: pl[1], on: i === r.place, run: function () {
          if (i === r.place) { toast('It is already in ' + pl[0]); return; }
          runnerAsk(it, 'Migrate to ' + pl[0] + '?', 'Migrated to ' + pl[0], stop.concat(['Its branch is pushed, then its worktree in ' + PLACES[r.place][0] + ' is removed.', 'The next run sets its files up in ' + pl[0] + '.']), 'Remove and migrate', function () { r.place = i; r.on = false; }); } }; }) }; } },
        { l: 'Reset environment…', run: function () { runnerAsk(it, 'Reset environment?', 'Environment reset', stop.concat(['Its branch is pushed, then its worktree is removed and made again.', 'Files git ignores (.env, build outputs) are lost.']), 'Reset environment', function () { r.on = false; }); } },
        r.defer ? { l: 'Bring back', sep: true, run: function () { r.defer = ''; runnerSay(it, 'Brought back'); } } : { l: 'Defer…', sep: true, run: function () { runnerDefer(it, at); } }];
    }
    function runnerDefer(it, at) { var r = runnerOf(it); S.menu = { kind: 'pick', title: 'Defer for', x: at.x, y: at.y, i: 0, items: ['1 hour', '4 hours', 'Until tomorrow', '1 week'].map(function (d) { return { l: d, run: function () { r.defer = d; runnerSay(it, 'Deferred: ' + d.toLowerCase()); } }; }) }; }
    function runnerMenu(it, at, more) { S.menu = { kind: 'pick', title: titleOf(it), x: at.x, y: at.y, i: 0, items: (runs(it) ? runnerItems(it, at) : []).concat(more || []) }; }
    function middle() { var b = el.getBoundingClientRect(); return { x: Math.round(b.width / 2 - 120), y: Math.round(b.height / 4) }; }
    function runnerSection(it) {
      if (!runs(it)) return ''; var r = runnerOf(it);
      return '<div class="zi-sec z-label">Runner</div><div class="z-sm">' + (r.on ? 'Running' : 'Stopped') + ' · ' + esc(PLACES[r.place][0]) + (r.defer ? ' · Deferred: ' + esc(r.defer.toLowerCase()) : '') + '</div><div style="display:flex;gap:6px">' +
        Button({ label: runnerDefault(it).l, size: 'sm', act: 'runner', arg: it.id + '|default' }) + Button({ icon: 'chevD', size: 'sm icon', act: 'runner', arg: it.id + '|menu', title: 'More runner actions' }) +
        Button({ label: r.defer ? 'Bring back' : 'Defer…', variant: 'ghost', size: 'sm', act: 'runner', arg: it.id + '|defer' }) + '</div>';
    }
    function runnerAct(t, arg) {
      var q = arg.split('|'), it = byId(q[0]), r = runnerOf(it), a = t.getBoundingClientRect(), b = el.getBoundingClientRect(), at = { x: a.left - b.left, y: a.bottom - b.top + 4 };
      if (q[1] === 'default') runnerDefault(it).run(); else if (q[1] === 'menu') runnerMenu(it, at); else if (r.defer) { r.defer = ''; runnerSay(it, 'Brought back'); } else runnerDefer(it, at);
    }
    function showConflict(kind) { S.conflict = { kind: kind, i: 0 }; render(); }
    /* REQ-FIRST-RUN-01: with no data folder configured, a small window of its own asks before the app opens */
    var FIRST_ROOT = '/Users/ana/Library/Application Support/tod';
    function showFirstRun() { S.first = { path: FIRST_ROOT, said: '' }; render(); }
    function renderFirstRun() {
      var f = S.first;
      return '<div class="zw-first-bg"></div><div class="zw-dialog zw-first" role="dialog" aria-label="Choose where tod keeps its data"><div class="t">Choose where tod keeps its data</div>' +
        '<div class="z-sec">Your tasks, settings and history go in one folder on this computer. Choose a new or empty folder, or one tod already uses.</div>' +
        '<label class="z-sm z-sec" for="zw-first-in">Data folder</label><div class="row"><input id="zw-first-in" class="z-field" autocomplete="off" spellcheck="false" placeholder="Full path of a folder" value="' + esc(f.path) + '">' + Button({ label: 'Choose…', size: 'sm', act: 'firstpick' }) + '</div>' +
        '<div class="z-ter z-sm">tod remembers the choice in ' + esc(FIRST_ROOT) + '/install.toml</div>' + (f.said ? '<div class="z-sm said" role="alert">' + esc(f.said) + '</div>' : '') +
        '<div class="row end">' + Button({ label: 'Quit', size: 'sm', act: 'firstquit' }) + Button({ label: 'Continue', variant: 'primary', size: 'sm', act: 'firstgo' }) + '</div></div>';
    }
    function firstGo() {
      var p = S.first.path.trim();
      S.first.said = !p ? 'Enter a folder.' : !/^[/~]/.test(p) ? 'Type the full path of the folder, starting from the top of the disk or from ~.' : '';
      if (!S.first.said) { S.first = null; el.focus(); toast('tod opened on ' + p); }
      render();
    }
    /* a problem in tod, selected in the shepherd panel */
    function renderGap(s, g) {
      return slotOpen(s) + '<div class="zw-slot-head">' + slotKind('inspector') + '<span class="t" title="' + esc(g.title) + '">' + esc(g.title) + '</span>' + pinBtn(s) + '</div><div class="zw-slot-body" data-sk="fix:' + g.id + '" style="padding:12px;gap:10px">' +
        '<div class="zi-desc">' + esc(g.text) + '</div><div class="zi-sec z-label">Problem in tod</div><div class="z-sm">' + GAP_ST[g.st][1] + '</div>' +
        g.tasks.map(function (t) { return '<div class="z-sm z-sec">Stopped ' + esc(byId(t).title) + '</div>'; }).join('') + (g.st === 'live' ? '' : '<div class="z-ter z-sm">' + GAP_WAITS + '</div>') + '</div></div>';
    }
    /* Design a mockup for one of the task's own obligations: the agent's page opens beside the window. */
    function designOf(key, on) {
      if (S.design === key) return '<div style="display:flex;flex-direction:column;gap:6px;padding:8px;border-radius:6px;background:var(--hover)"><span class="z-sm z-sec">The draft is not accepted yet.</span>' +
          '<input style="height:28px;padding:0 8px;border:1px solid var(--border);border-radius:5px;background:transparent;color:var(--text-primary)" aria-label="What to design or change" placeholder="What to design or change">' +
          '<div style="display:flex;gap:6px;flex-wrap:wrap">' + Button({ label: 'Open window', size: 'sm', act: 'toast', arg: 'The draft opens in a browser window beside this one' }) + Button({ label: 'Accept', size: 'sm', act: 'toast', arg: 'Saved as this obligation\'s mockup' }) + Button({ label: 'End design', variant: 'ghost', size: 'sm', act: 'design', arg: '' }) + '</div></div>';
      return on ? '<div>' + Button({ label: 'Design', size: 'sm', act: 'design', arg: key }) + '</div>' : '';
    }
    /* what is set on one task: closed until asked for, then open in every inspector */
    function setupSection(it) {
      if (it.type !== 'Task') return '';
      var head = '<div class="zi-sec z-label"><span class="z-link" role="button" data-act="setup">' + (S.setupOpen ? '▾' : '▸') + ' Setup</span></div>';
      if (!S.setupOpen) return head;
      var pick = function (v) { return Button({ label: v, variant: 'ghost', size: 'sm', act: 'toast', arg: 'Opens its choices beneath it' }); };
      var cap = function (name, on, more) { return '<dt>' + name + '</dt><dd>' + Badge({ label: on ? 'On' : 'Off', tone: on ? 'accent' : '' }) + (more || '') + '</dd>'; };
      return head + '<dl class="zi-fields"><dt>State</dt><dd>' + pick(it.phase || 'Proposed') + '</dd>' +
        cap('Agent', false, '<span class="z-ter z-sm">Claude · opus · high, from an ancestor</span>') +
        cap('Files', true, pick('Worktrees') + '<span class="z-mono z-sm">task/' + esc(it.id.toLowerCase()) + '</span>') +
        cap('Environment', true, '<span class="z-link z-sm" data-act="toast" data-arg="A secret’s value is typed masked and never shown again">Add variable or secret</span>') +
        cap('Lifecycle config', true, '<span class="z-link z-sm" data-act="toast" data-arg="Opens this task’s phases in Settings">Skills, agents and checks by phase</span>') + '</dl>';
    }
    function renderInspector(s) {
      var F = S.surface === 'view' && S.focus === s.id, it = byId(shownIn(s)), fs = s.panel.follow && s.panel.follow.slot;
      var gap = S.shep.gaps.filter(function (g) { return 'fix:' + g.id === shownIn(s); })[0];
      if (gap) return renderGap(s, gap);
      var body;
      if (!it) body = '<div class="z-sec" style="padding:24px;text-align:center">Select an item and press Enter</div>';
      else {
        var ob = effectiveObligations(it);
        body = '<div class="zi-meta"><span class="z-mono z-ter">' + esc(it.id) + '</span>' + (it.phase ? Badge({ label: it.phase }) : '') + '</div>' +
          '<div class="zi-desc">' + esc(it.desc) + (it.type === 'Task' ? ' <span class="z-link z-sm" data-act="toast" data-arg="Edits the description in a dialog; ⌘Enter saves">Edit</span>' : '') + '</div>' +
          (it.decision ? DecisionCard({ decision: it.decision, item: it.id, keys: F }) : '') + runnerSection(it) + pullSection(it) + opsSection(it) + implSection(it) + productSection(it) + suggestSection(it) + setupSection(it) +
          '<dl class="zi-fields">' +
          '<dt>Tags</dt><dd>' + (it.tags || []).map(function (t) { return Badge({ label: t, tone: t === 'Keyboard-first' ? 'accent' : '' }); }).join('') + '<span class="z-link z-sm" data-act="toast" data-arg="Edit tags shows manual and automatic tags">Edit</span></dd>' +
          (it.cost != null ? '<dt>Agent cost</dt><dd>$' + it.cost.toFixed(2) + '</dd>' : '') +
          Object.keys(it.rel).map(function (k) { return '<dt>' + esc(k) + '</dt><dd>' + relLinks(it.rel[k]) + '</dd>'; }).join('') + '</dl>' +
          workSection(it) +
          (ob.length ? '<div class="zi-sec z-label">Effective obligations</div>' + ob.map(function (o) { var x = byId(o.id); return '<div class="zi-ob">' + icon(x && x.type === 'Constraint' ? 'con' : 'req', 'z-ter') + '<span><span class="z-link" data-act="inspect" data-arg="' + o.id + '">' + esc(x ? x.title : o.id) + '</span> <span class="z-mono z-ter">' + esc(o.id) + '</span></span><span class="src">' + Badge({ label: o.src, tone: /^Tag/.test(o.src) ? 'accent' : '' }) + '</span></div>'; }).join('') : '') +
          (recOf(it.id) ? '' : '<div class="zi-sec z-label" style="display:flex;gap:8px">Activity<span class="z-link" data-act="toast" data-arg="Opens the Activity collection narrowed to this item (Text contains its id) in the next slot">Show all</span></div><div class="z-sm z-sec" style="display:flex;flex-direction:column;gap:4px;padding:0 8px">' +
          (it.type === 'Task' ? '<span>Review agent recorded 2 findings · 25m</span><span>You moved it to Review · 2h</span><span>Implement agent finished 6 steps · 3h</span>' : '<span>Revision 2 saved · yesterday</span><span>Linked to ' + esc((it.rel['Exercised by'] || ['a task'])[0]) + ' · 3d</span>') + '</div>') +
          (it.type === 'Task' ? '<div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px">' + OUTLINE_EDITS.map(function (e) { return Button({ label: e[0], variant: 'ghost', size: 'sm', act: 'toast', arg: e[1] }); }).join('') + '</div>' : '') +
          (it.type === 'Task' ? '<div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px">' + OPEN_WORK.map(function (e) { return Button({ label: e[0], size: 'sm', act: 'toast', arg: e[1] }); }).join('') + '</div>' : '') +
          '<div style="display:flex;gap:6px;margin-top:8px">' + Button({ label: 'Chat with an agent about this', icon: 'spark', size: 'sm', act: 'chatabout', arg: it.id }) + Button({ label: 'Improve this', variant: 'ghost', size: 'sm', act: 'toast', arg: 'Lesson editor opens with this item as its source' }) + '</div>';
      }
      return slotOpen(s) + '<div class="zw-slot-head">' + (it ? slotKind('inspector') + RowIcons(it, chatState(it.id), true) + '<button type="button" class="t zw-navto" data-act="navto" data-arg="' + s.id + '" title="Navigate to ' + esc(titleOf(it)) + '">' + esc(titleOf(it)) + icon('chevD', 'z-ter') + '</button>' : slotTitle('inspector', fs ? 'Nothing selected in ' + panelName(fs) : 'Nothing selected')) + '<span class="sp"></span>' +
        pinBtn(s) + '</div><div class="zw-slot-body" data-sk="' + (it ? it.id : '') + '" style="padding:12px;gap:10px">' + body + '</div></div>';
    }
    function chatState(id) { var l = S.chats[id]; if (!l || !l.length) return null; if (l[l.length - 1].who === 'working') return 'working'; return S.unseen[id] ? 'unseen' : 'seen'; }
    function finishTurn(id, reply) {
      var log = S.chats[id]; if (!log || !log.length || log[log.length - 1].who !== 'working') return;
      log.pop(); log.push(reply);
      var shown = S.surface === 'view' && allSlots().some(function (x) { return x.panel && x.panel.kind === 'conversation' && (S.bound.conversation === x.id ? S : S.pst[x.id] || {}).chatTarget === id; });
      if (!shown) S.unseen[id] = true;
      render();
    }
    /* a conversation's title is its session name; until named, its first message */
    function convTitle(log) { var u = (log || []).filter(function (m) { return m.who === 'user'; })[0]; if (!u) return 'New conversation'; var t = u.text.replace(/\s+/g, ' ').trim(); return t.length > 48 ? t.slice(0, 47) + '…' : t; }
    function renderChat(s) {
      var F = S.surface === 'view' && S.focus === s.id;
      delete S.unseen[S.chatTarget];
      var t = byId(S.chatTarget), log = S.chats[S.chatTarget] || [];
      var sessions = S.sessionsOpen ? '<div class="zc-sessions">' + [['Cost field question', 'now', true, chatState(S.chatTarget)], ['Split prototype tasks', 'now', false, 'working'], ['Fixture data', 'Mon', false, 'permission'], ['Rename the fields', 'Mon', false, 'unseen']].map(function (s) { return '<div class="z-row' + (s[2] ? ' cur' : '') + '">' + (ChatIcon(s[3]) || '<span style="width:14px"></span>') + '<span class="ttl">' + s[0] + '</span><span class="z-ter z-sm">' + s[1] + '</span></div>'; }).join('') + '</div>' : '';
      var msgs = log.map(function (m) {
        if (m.who === 'user') return '<div class="zc-user">' + esc(m.text) + '</div>';
        if (m.who === 'working') return '<div class="zc-who">' + StatusIcon({ status: 'Working', tip: false }) + ' Working…</div>';
        var d = m.decisionOf ? byId(m.decisionOf) : null;
        return '<div class="zc-agent"><div class="zc-who">' + icon('spark') + ' ' + esc(MODELS[S.model]) + '</div>' + (m.text ? '<div>' + esc(m.text) + '</div>' : '<div class="z-sec">Done, no notes</div>') +
          (d && d.decision ? DecisionCard({ decision: d.decision, item: d.id, keys: F && !d.decision.answer }) : '') +
          (m.changes || []).map(function (c, ci) { return '<div class="zc-change' + (c.kind === 'suggested' ? ' suggested' : '') + '">' + icon(c.kind === 'suggested' ? 'tag' : 'pen', 'z-ter') + '<span style="flex:1">' + esc(c.text) + '</span>' + (c.kind === 'suggested' ? (c.done ? Badge({ label: c.done, tone: c.done === 'Accepted' ? 'success' : '' }) : Button({ label: 'Accept', size: 'sm', act: 'acceptsug', arg: log.indexOf(m) + '|' + ci }) + Button({ label: 'Dismiss', variant: 'ghost', size: 'sm', act: 'dismisssug', arg: log.indexOf(m) + '|' + ci })) : '<span class="z-ter z-sm">Recorded</span>') + '</div>'; }).join('') + '</div>';
      }).join('') || '<div class="z-sec" style="text-align:center;padding:24px 8px"><div style="font-size:28px;font-weight:600;line-height:32px;color:var(--text-primary);margin-bottom:6px">Ask about ' + esc(t ? titleOf(t) : 'this') + '</div>The agent gets this item\'s context. It can answer, decide with you, or change things; every change is reversible.</div>';
      var draft = S.draft[S.chatTarget] || '';
      /* what this conversation changed in the outline, reversed one by one or all at once */
      var made = [].concat.apply([], log.map(function (m) { return (m.changes || []).filter(function (c) { return c.kind === 'recorded'; }); }));
      var gone = made.filter(function (c) { return c.reversed; }).length, left = made.length - gone;
      var changes = made.length ? '<div class="zc-target"><span class="z-link" style="flex:1" data-act="changes">' + made.length + (made.length === 1 ? ' change' : ' changes') + (gone ? ', ' + gone + ' reversed' : '') + '</span>' + (left > 1 ? '<span class="z-link z-sm" data-act="reverse" data-arg="all">Reverse all</span>' : '') + '</div>' +
        (S.changesOpen ? '<div class="zc-sessions">' + made.map(function (c, i) { return '<div class="zc-change"><span style="flex:1' + (c.reversed ? ';color:var(--text-tertiary)' : '') + '">' + esc(c.text) + '</span><span class="z-link z-sm" data-act="reverse" data-arg="' + i + '">' + (c.reversed ? 'Apply again' : 'Reverse') + '</span></div>'; }).join('') + '</div>' : '') : '';
      return slotOpen(s) + '<div class="zw-slot-head">' + slotTitle('conversation', convTitle(log)) + '<span class="sp"></span>' + pinBtn(s) +
        Button({ icon: 'history', variant: 'ghost', size: 'sm icon', act: 'sessions', title: 'Sessions' }) + (log.length ? Button({ icon: 'terminal', variant: 'ghost', size: 'sm icon', act: 'toast', arg: 'Goes on with this conversation in the agent’s own CLI', title: 'Continue in a terminal' }) : '') + Button({ icon: 'chatNew', variant: 'ghost', size: 'sm icon', act: 'newchat', title: 'New conversation' }) + '</div>' + sessions +
        '<div class="zc-target">' + (t ? icon(TYPE_ICON[t.type], 'z-ter') + '<span style="flex:1;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">About <span class="z-link" data-act="inspect" data-arg="' + t.id + '">' + esc(titleOf(t)) + '</span></span>' : '<span style="flex:1"></span>') +
        '</div>' +
        /* what the next message runs on; picking starts nothing */
        '<div class="zc-target">' + Button({ label: 'Claude', size: 'sm', act: 'toast', arg: 'Claude, Codex, Cursor or Antigravity', title: 'Agent' }) + Button({ label: MODELS[S.model], size: 'sm', act: 'model', title: 'Model' }) + Button({ label: 'high', size: 'sm', act: 'toast', arg: 'Effort', title: 'Effort' }) + '<span class="z-ter z-sm">Default</span></div>' + changes +
        '<div class="zc-log" data-sk="' + esc(S.chatTarget) + '">' + msgs + '</div>' +
        '<div class="zc-composer' + (F ? ' focused' : '') + '"><textarea id="zw-chat-in" placeholder="Ask, or tell the agent what to change">' + esc(draft) + '</textarea><div class="zc-tools">' +
        Button({ icon: 'clip', variant: 'ghost', size: 'sm icon', act: 'toast', arg: 'Attach files or @mention items' }) +
        '<span class="sp"></span><span class="z-ter z-sm">⌘↵</span>' + Button({ icon: 'send', variant: 'primary', size: 'sm icon', act: 'send', title: 'Send (⌘↵)' }) + '</div></div></div>';
    }
    /* lifecycle surface */
    /* nodes: id, label, sub, column, row */
    function lcGraph(nodes, edges) { return { nodes: nodes.map(function (n) { return { id: n[0], label: n[1], sub: n[2], col: n[3], row: n[4], kind: n[2].indexOf('gate') === 0 ? 'gate' : 'step', end: n[2] === 'end' || !!n[5] }; }), edges: edges.map(function (e) { return { from: e[0], to: e[1], label: e[2], back: !!e[3] }; }) }; }
    var LC = lcGraph(
      [['proposed', 'Proposed', 'operator', 0, 0], ['design', 'Design', 'phase agent', 1, 0], ['planning', 'Planning', 'phase agent', 2, 0], ['implement', 'Implement', 'agent', 3, 0], ['verify', 'Verify', 'agent', 4, 0],
        ['fix', 'Fix findings', 'agent', 3, 1], ['review', 'Run review', 'agent ×2', 4, 1], ['pr', 'Open pull request', 'agent', 5, 1], ['merge', 'Merge', 'gate · GitHub', 5, 2], ['release', 'Release', 'gate · GitHub', 4, 2], ['learn', 'Learn', 'phase agent', 3, 2, true]],
      [['proposed', 'design', 'Approved'], ['design', 'planning', 'Certified'], ['planning', 'implement', 'Certified'], ['implement', 'verify', 'Tests green'], ['verify', 'review', 'All verified'], ['review', 'pr', 'Clean'], ['review', 'fix', 'Open findings'], ['fix', 'review', 'Fix recorded', 1],
        ['review', 'design', 'Redesign required', 1], ['verify', 'implement', 'Failed', 1], ['pr', 'merge', 'Approved, checks pass'], ['merge', 'release', 'Merged'], ['release', 'learn', 'Released']]);
    var LC_INFO = {
      review: { kind: 'Agent action', lines: [['Action', 'Run review · v4'], ['Agents', 'Main reviewer and risk reviewer, fresh sessions'], ['Model', 'Claude Opus 5.5 · high'], ['Skills', 'code-review; review-lenses'], ['Outputs', 'disposition, reviewed commit, findings']] },
      fix: { kind: 'Agent action', lines: [['Action', 'Fix findings · v3'], ['Model', 'Claude Sonnet 5.5 · medium'], ['Outputs', 'changed commit, answered findings']] },
      pr: { kind: 'Agent action', lines: [['Action', 'Open pull request · v2'], ['Waits on', 'Required checks, review bot score']] }
    };
    /* one Lifecycle surface: the workflow list, the chosen workflow's graph, and the chosen step */
    var LC_DEFAULT = LC, GV = {};
    var LC_REVIEW = lcGraph([['review', 'Run review', 'agent ×2', 0, 0], ['fix', 'Fix findings', 'agent', 0, 1], ['done', 'Done', 'end', 1, 0]], [['review', 'done', 'Clean'], ['review', 'fix', 'Open findings'], ['fix', 'review', 'Fix recorded', 1]]);
    function flows() { return S.flows || (S.flows = [{ id: 'default', name: 'Default', rev: 7, g: LC_DEFAULT }, { id: 'reviewfix', name: 'Review and fix', rev: 2, g: LC_REVIEW }]); }
    function curFlow() { return flows().filter(function (f) { return f.id === S.flow; })[0] || flows()[0]; }
    function openFlow(id) { S.flow = id; LC = curFlow().g; S.lcSel = LC.nodes[0].id; }
    function addDraft(name, g) { var id = 'd' + flows().length; S.flows.push({ id: id, name: name, rev: null, g: g }); openFlow(id); }
    function lcG() { var fl = curFlow(); return fl.dg || fl.g; }
    /* ---------- editing the graph in place ----------
       Select a step or an arrow and act on it by key or pointer. A published revision is never edited: the first edit makes a draft of it,
       later edits update that draft, and Publish makes the next revision. What is wrong is marked where it is, and Publish names it. */
    var lcN = 0;
    function lcBack(g) { /* a route back to a step already on the way here is a return */
      var out = {}, st = {}; g.edges.forEach(function (e) { (out[e.from] = out[e.from] || []).push(e); });
      function walk(id) { st[id] = 1; (out[id] || []).forEach(function (e) { e.back = st[e.to] === 1; if (!st[e.to]) walk(e.to); }); st[id] = 2; }
      if (g.nodes.length) walk(g.nodes[0].id); g.nodes.forEach(function (n) { if (!st[n.id]) walk(n.id); });
    }
    function lcProblems(g) {
      var pn = {}, pe = {}, list = [], out = {}, byId = {}, seen = {}, fin = {}, st = g.nodes.length ? [g.nodes[0].id] : [], ch = true;
      g.nodes.forEach(function (n) { byId[n.id] = n; if (n.end) fin[n.id] = 1; });
      g.edges.forEach(function (e, i) { (out[e.from] = out[e.from] || []).push(i); });
      while (st.length) { var id = st.pop(); if (seen[id]) continue; seen[id] = 1; (out[id] || []).forEach(function (i) { st.push(g.edges[i].to); }); }
      while (ch) { ch = false; g.edges.forEach(function (e) { if (fin[e.to] && !fin[e.from]) { fin[e.from] = 1; ch = true; } }); }
      function node(id, m) { if (!pn[id]) { pn[id] = m; list.push({ sel: id, msg: byId[id].label + ': ' + m }); } }
      g.nodes.forEach(function (n) {
        var o = (out[n.id] || []).length;
        if (!seen[n.id]) node(n.id, 'Connect this step to the start.');
        else if (n.end && o) node(n.id, 'An end step has no routes out.');
        else if (!n.end && !o) node(n.id, 'Give this step a way out, or make it an end.');
        else if (!n.end && !fin[n.id]) node(n.id, 'Nothing from here reaches an end: it runs in a loop.');
      });
      g.edges.forEach(function (e, i) {
        var w = byId[e.from].label + ' → ' + byId[e.to].label;
        if (!e.label) { pe[i] = 'Give this route a condition.'; list.push({ sel: 'e' + i, msg: w + ': ' + pe[i] }); }
        else if (e.label === 'otherwise' && (out[e.from] || []).some(function (j) { return j < i && g.edges[j].label === 'otherwise'; })) { pe[i] = 'Only one route out of a step can be otherwise.'; list.push({ sel: 'e' + i, msg: w + ': ' + pe[i] }); }
      });
      if (!g.nodes.some(function (n) { return n.end && seen[n.id]; })) list.push({ sel: null, msg: 'Add an end step the start can reach.' });
      return { node: pn, edge: pe, list: list };
    }
    function lcNear(g, id, D) {
      var at = graphLayout(g.nodes, g.edges), c = at[id], best = null, bs = 1e9; if (!c) return null;
      g.nodes.forEach(function (n) { if (n.id === id) return; var a = at[n.id], along = (a.x - c.x) * D[0] + (a.y - c.y) * D[1], off = Math.abs((a.x - c.x) * D[1]) + Math.abs((a.y - c.y) * D[0]); if (along > 0 && off <= along * 2 && along + off * 2 < bs) { bs = along + off * 2; best = n.id; } });
      return best;
    }
    function lcIsEdge(id) { return /^e\d+$/.test(id || ''); }
    function lcView() {
      var fl = curFlow(), g = lcG(), P = lcProblems(g), m = S.lcMode, sel = S.lcSel, tools = [], nd;
      if ((!lcIsEdge(sel) && !g.nodes.some(function (n) { return n.id === sel; })) || (lcIsEdge(sel) && !g.edges[+sel.slice(1)])) sel = S.lcSel = g.nodes[0].id;
      nd = g.nodes.filter(function (n) { return n.id === sel; })[0];
      if (!m && lcIsEdge(sel)) tools = [{ label: 'Insert step', act: 'lctool', arg: 'insert', key: 'I' }, { label: 'Condition', act: 'lctool', arg: 'cond', key: '↵' }, { label: g.edges[+sel.slice(1)].label === 'otherwise' ? 'Make conditional' : 'Make otherwise', act: 'lctool', arg: 'other', key: 'O' }, { label: 'Delete', act: 'lctool', arg: 'del', key: '⌫' }];
      else if (!m) tools = (nd.end ? [] : [{ label: 'Add step', act: 'lctool', arg: 'add', key: 'A' }, { label: 'Connect', act: 'lctool', arg: 'connect', key: 'C' }]).concat([{ label: 'Rename', act: 'lctool', arg: 'rename', key: '↵' }, { label: 'Delete', act: 'lctool', arg: 'del', key: '⌫' }]);
      return { key: fl.id, label: fl.name + ' workflow', act: 'lcsel', selected: sel, tools: tools, handle: !m && !lcIsEdge(sel) && !nd.end, preview: m && m.type === 'connect' ? { from: m.from, to: m.target } : null,
        edges: g.edges.map(function (e, i) { var c = clone(e); if (P.edge[i]) c.problem = P.edge[i]; if (m && m.type === 'cond' && m.i === i) c.edit = { val: m.val }; return c; }),
        nodes: g.nodes.map(function (n) { var c = clone(n); c.here = fl.id === 'default' && n.id === 'review'; if (P.node[n.id]) c.problem = P.node[n.id]; if (m && m.type === 'rename' && m.id === n.id) c.edit = { val: m.val }; return c; }) };
    }
    function lcEdit(label) {
      var fl = curFlow(); if (fl.rev && !fl.dg) { fl.dg = clone(fl.g); S.lcToast = 'Editing a draft: revision ' + fl.rev + ' stays published until you publish'; }
      var g = fl.dg || fl.g; hint = label; return g;
    }
    /* a new step goes beside the one it follows, in the first free place; the rest of the layout stays where it is */
    function lcPlace(g, id, near) {
      var n = g.nodes.filter(function (x) { return x.id === id; })[0], f = g.nodes.filter(function (x) { return x.id === near; })[0];
      if (!n || !f || f.col == null) return; var col = f.col + 1, row = f.row;
      while (g.nodes.some(function (x) { return x !== n && x.col === col && x.row === row; })) row++;
      n.col = col; n.row = row;
    }
    function lcDone(g) { lcBack(g); if (S.lcToast) { var t = S.lcToast; S.lcToast = null; toast(t); } else render(); }
    function lcSet(g) { var fl = curFlow(); if (fl.dg) fl.dg = g; else fl.g = g; }
    function lcNewId(g) { var id; do { id = 's' + (++lcN); } while (g.nodes.some(function (n) { return n.id === id; })); return id; }
    function lcAdd() {
      if (lcIsEdge(S.lcSel)) return lcInsert();
      var g0 = lcG(), from = g0.nodes.filter(function (n) { return n.id === S.lcSel; })[0]; if (!from) return;
      if (from.end) { toast('An end step has nothing after it'); return; }
      var g = lcEdit('Added a step after ' + from.label), id = lcNewId(g);
      g.nodes.push({ id: id, label: 'New step', sub: 'phase agent', kind: 'step' });
      g.edges.push({ from: from.id, to: id, label: g.edges.some(function (e) { return e.from === from.id; }) ? '' : 'otherwise' });
      lcPlace(g, id, from.id); S.lcSel = id; S.lcMode = { type: 'rename', id: id, val: 'New step', fresh: true }; lcDone(g);
    }
    function lcInsert() {
      var i = +S.lcSel.slice(1), e0 = lcG().edges[i]; if (!e0) return;
      var g = lcEdit('Inserted a step in a route'), e = g.edges[i], id = lcNewId(g), to = e.to;
      g.nodes.push({ id: id, label: 'New step', sub: 'phase agent', kind: 'step' }); e.to = id; g.edges.push({ from: id, to: to, label: 'otherwise' });
      lcPlace(g, id, e.from); S.lcSel = id; S.lcMode = { type: 'rename', id: id, val: 'New step', fresh: true }; lcDone(g);
    }
    function lcLink(from, to) {
      S.lcMode = { type: 'connect', from: from, target: to || from };
      if (to) lcConnectTo(to); else toast('Drop the arrow on a step to connect it. Nothing was connected.');
      if (S.lcMode && S.lcMode.type === 'connect') { S.lcMode = null; render(); }
    }
    function lcConnectTo(to) {
      var m = S.lcMode, g0 = lcG(); if (!m || m.type !== 'connect') return;
      if (g0.edges.some(function (e) { return e.from === m.from && e.to === to; })) { toast('Those two steps are already connected'); return; }
      var name = function (id) { return g0.nodes.filter(function (n) { return n.id === id; })[0].label; };
      var g = lcEdit('Connected ' + name(m.from) + ' to ' + name(to));
      g.edges.push({ from: m.from, to: to, label: g.edges.some(function (e) { return e.from === m.from; }) ? '' : 'otherwise' });
      S.lcMode = null; S.lcSel = 'e' + (g.edges.length - 1); lcDone(g);
    }
    function lcDelete() {
      var g0 = lcG(), sel = S.lcSel;
      if (lcIsEdge(sel)) { var g = lcEdit('Deleted a route'), e = g.edges.splice(+sel.slice(1), 1)[0]; S.lcSel = e.from; lcDone(g); return; }
      if (g0.nodes.length < 2) { toast('A workflow needs at least one step'); return; }
      var n = g0.nodes.filter(function (x) { return x.id === sel; })[0]; if (!n) return;
      var g2 = lcEdit('Deleted the step ' + n.label); g2.nodes = g2.nodes.filter(function (x) { return x.id !== sel; }); g2.edges = g2.edges.filter(function (e) { return e.from !== sel && e.to !== sel; });
      lcSet(g2); S.lcSel = g2.nodes[0].id; lcDone(g2);
    }
    function lcStart(type) {
      var g = lcG(); if (type === 'rename') { var n = g.nodes.filter(function (x) { return x.id === S.lcSel; })[0]; if (n) S.lcMode = { type: 'rename', id: n.id, val: n.label, fresh: true }; }
      else if (lcIsEdge(S.lcSel)) S.lcMode = { type: 'cond', i: +S.lcSel.slice(1), val: g.edges[+S.lcSel.slice(1)].label, fresh: true };
      else if (type === 'connect') { var f = g.nodes.filter(function (x) { return x.id === S.lcSel; })[0]; if (f && !f.end) S.lcMode = { type: 'connect', from: f.id, target: lcNear(g, f.id, [0, 1]) || lcNear(g, f.id, [1, 0]) || lcNear(g, f.id, [0, -1]) || f.id }; }
      render();
    }
    function lcCommit() {
      var m = S.lcMode, g0 = lcG(), val = (m.val || '').trim();
      if (m.type === 'rename') {
        if (!val) { toast('A step needs a name'); return; }
        var n0 = g0.nodes.filter(function (x) { return x.id === m.id; })[0]; S.lcMode = null;
        if (n0 && n0.label !== val) { var g = lcEdit('Renamed ' + n0.label + ' to ' + val); g.nodes.filter(function (x) { return x.id === m.id; })[0].label = val; lcDone(g); } else render();
      } else if (m.type === 'cond') {
        var e0 = g0.edges[m.i], to = !val || val.toLowerCase() === 'otherwise' ? 'otherwise' : val;
        if (to === 'otherwise' && g0.edges.some(function (e, j) { return j !== m.i && e.from === e0.from && e.label === 'otherwise'; })) { toast('That step already has an otherwise route'); return; }
        S.lcMode = null;
        if (e0.label !== to) { var g1 = lcEdit('Changed a condition to ' + to); g1.edges[m.i].label = to; lcDone(g1); } else render();
      }
      el.focus();
    }
    function lcOther(i) {
      var g0 = lcG(), e0 = g0.edges[i]; if (!e0) return;
      if (e0.label !== 'otherwise' && g0.edges.some(function (e, j) { return j !== i && e.from === e0.from && e.label === 'otherwise'; })) { toast('That step already has an otherwise route'); return; }
      var g = lcEdit(e0.label === 'otherwise' ? 'Made a route conditional' : 'Made a route otherwise'); g.edges[i].label = e0.label === 'otherwise' ? '' : 'otherwise'; lcDone(g);
    }
    function lcMoveEdge(i, by) {
      var g0 = lcG(), e = g0.edges[i], sib = g0.edges.map(function (x, j) { return x.from === e.from ? j : -1; }).filter(function (j) { return j >= 0; }), nx = sib[sib.indexOf(i) + by];
      if (nx == null) return; var g = lcEdit('Moved a route ' + (by < 0 ? 'earlier' : 'later')), t = g.edges[i]; g.edges[i] = g.edges[nx]; g.edges[nx] = t; S.lcSel = 'e' + nx; lcDone(g);
    }
    function lcEntry() {
      var g0 = lcG(), n = g0.nodes.filter(function (x) { return x.id === S.lcSel; })[0]; if (!n || g0.nodes[0] === n) return;
      var g = lcEdit('Made ' + n.label + ' the start'); g.nodes = [g.nodes.filter(function (x) { return x.id === S.lcSel; })[0]].concat(g.nodes.filter(function (x) { return x.id !== S.lcSel; }));
      lcSet(g); lcDone(g);
    }
    function lcEndToggle() {
      var g0 = lcG(), n0 = g0.nodes.filter(function (x) { return x.id === S.lcSel; })[0]; if (!n0) return;
      var g = lcEdit(n0.end ? n0.label + ' is no longer an end' : n0.label + ' ends the workflow'), n = g.nodes.filter(function (x) { return x.id === S.lcSel; })[0];
      n.end = !n.end; if (n.end) g.edges = g.edges.filter(function (e) { return e.from !== n.id; }); lcDone(g);
    }
    function lcNextProblem() {
      var P = lcProblems(lcG()).list.filter(function (x) { return x.sel; }); if (!P.length) { toast('No problems'); return; }
      S.lcSel = P[(P.map(function (x) { return x.sel; }).indexOf(S.lcSel) + 1) % P.length].sel;
    }
    function lcPublish() {
      var fl = curFlow(), g = fl.dg || fl.g, P = lcProblems(g).list;
      if (!fl.dg && fl.rev) { toast('Revision ' + fl.rev + ' is published; edit it to make a draft'); return; }
      if (P.length) { if (P[0].sel) S.lcSel = P[0].sel; toast('Not published: ' + P[0].msg + (P.length > 1 ? ' (+' + (P.length - 1) + ' more, marked on the graph)' : '')); return; }
      hint = 'Published ' + fl.name + ' revision ' + ((fl.rev || 0) + 1); if (fl.dg) { fl.g = fl.dg; fl.dg = null; } fl.rev = (fl.rev || 0) + 1; toast('Published revision ' + fl.rev);
    }
    function lcDiscard() { var fl = curFlow(); if (!fl.dg) return; hint = 'Discarded the draft of ' + fl.name; fl.dg = null; S.lcMode = null; S.lcSel = fl.g.nodes[0].id; render(); }
    function lcKey(e) {
      var k = e.key, g = lcG(), m = S.lcMode, sel = S.lcSel, ed = lcIsEdge(sel), D = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[k], lk = k.length === 1 ? k.toLowerCase() : k;
      if (m && m.type === 'connect') {
        if (D) { var nx = lcNear(g, m.target, D); if (nx) m.target = nx; render(); } else if (k === 'Enter') lcConnectTo(m.target); else if (k === 'Escape') { S.lcMode = null; render(); }
        return true;
      }
      if (e.metaKey || e.ctrlKey) return false;
      if (ed) {
        var ei = +sel.slice(1), edg = g.edges[ei]; if (!edg) return false;
        if (e.altKey && (k === 'ArrowLeft' || k === 'ArrowRight')) { lcMoveEdge(ei, k === 'ArrowLeft' ? -1 : 1); return true; }
        if (e.altKey || (e.shiftKey && D)) return false;
        var sib = g.edges.map(function (x, j) { return x.from === edg.from ? j : -1; }).filter(function (j) { return j >= 0; }), at = sib.indexOf(ei);
        if (k === 'ArrowUp' || k === 'Escape') S.lcSel = edg.from; else if (k === 'ArrowDown') S.lcSel = edg.to;
        else if (k === 'ArrowLeft' || lk === '[') S.lcSel = 'e' + sib[Math.max(0, at - 1)]; else if (k === 'ArrowRight' || lk === ']') S.lcSel = 'e' + sib[Math.min(sib.length - 1, at + 1)];
        else if (k === 'Enter') { lcStart('cond'); return true; } else if (k === 'Delete' || k === 'Backspace') { lcDelete(); return true; } else if (lk === 'o') { lcOther(ei); return true; } else if (lk === 'i') { lcInsert(); return true; } else if (lk === 'n') lcNextProblem();
        else return false;
        render(); return true;
      }
      if (e.altKey) return false;
      var out = g.edges.map(function (x, j) { return x.from === sel ? j : -1; }).filter(function (j) { return j >= 0; });
      if (lk === 'a') lcAdd(); else if (lk === 'c') lcStart('connect'); else if (k === 'Enter') lcStart('rename'); else if (k === 'Delete' || k === 'Backspace') lcDelete(); else if (lk === 'e') lcEntry();
      else if (lk === ']' && out.length) { S.lcSel = 'e' + out[0]; render(); } else if (lk === '[' && out.length) { S.lcSel = 'e' + out[out.length - 1]; render(); } else if (lk === 'n') { lcNextProblem(); render(); }
      else return false;
      return true;
    }
    function bindLcEdit() {
      var m = S.lcMode, inp = m && (m.type === 'rename' || m.type === 'cond') ? el.querySelector('[data-lcedit]') : null; if (!inp) return;
      inp.focus(); if (m.fresh) { inp.select(); m.fresh = false; } else inp.setSelectionRange(inp.value.length, inp.value.length);
      inp.addEventListener('input', function () { m.val = inp.value; });
      inp.addEventListener('keydown', function (e) { e.stopPropagation(); if (e.key === 'Enter') { e.preventDefault(); lcCommit(); } else if (e.key === 'Escape') { e.preventDefault(); S.lcMode = null; render(); el.focus(); } });
    }
    function renderLifecycle() {
      var fl = curFlow(), cur = lcG(), PR = lcProblems(cur); LC = cur;
      function pos(id) { return LC.nodes.filter(function (n) { return n.id === id; })[0]; }
      var sel = S.lcSel, info, lcTitle;
      if (/^e\d+$/.test(sel)) {
        var e = LC.edges[+sel.slice(1)];
        lcTitle = 'Route: ' + e.label;
        info = '<div class="z-label">Route</div><div class="z-sec z-sm">' + esc(pos(e.from).label) + ' → ' + esc(pos(e.to).label) + '</div>' +
          '<div class="z-label" style="margin-top:8px">Condition · All of</div>' + (e.label === 'Clean' ? [['Run review · disposition', 'equals', 'Clean'], ['Run review · reviewed commit', 'equals', 'Current change · commit'], ['Review findings · open count', 'equals', '0']] : [[pos(e.from).label + ' · result', 'equals', e.label]]).map(function (c) { return '<div class="z-strip" style="padding:6px"><span class="z-chip"><span class="f">' + esc(c[0]) + '</span><span class="op">' + esc(c[1]) + '</span>' + esc(c[2]) + '</span></div>'; }).join('') +
          '<div class="z-sm z-sec">Preview: <span class="z-badge success">true</span> on the last recorded observation</div>' + Button({ label: 'Add clause', size: 'sm', icon: 'plus', act: 'toast', arg: 'Field and operator pickers come from the source schema' }) + '<div class="z-sec z-sm" style="margin-top:8px">On the graph, ↵ types this condition as one line, like findings &gt; 0 and approved = false. Groups and nots are edited here.</div>';
      } else {
        var n = pos(sel) || LC.nodes[0], x = LC_INFO[n.id] || { kind: n.kind === 'gate' ? 'Gate' : 'Phase', lines: [['Agent', n.sub], ['Model', 'inherited']] };
        lcTitle = n.label;
        info = '<div class="z-label">' + esc(x.kind) + '</div>' + (fl.id === 'default' && n.id === 'review' ? Badge({ label: 'Current: Exercise the query bar', tone: 'accent' }) : '') +
          '<dl class="zi-fields">' + x.lines.map(function (l) { return '<dt>' + esc(l[0]) + '</dt><dd>' + esc(l[1]) + '</dd>'; }).join('') + '</dl>' +
          '<div class="z-label" style="margin-top:8px">Leaves by</div>' + (LC.edges.filter(function (e) { return e.from === n.id; }).map(function (e) { return '<div class="z-sm"><span class="z-link" data-act="lcsel" data-arg="e' + LC.edges.indexOf(e) + '">' + esc(e.label || 'no condition yet') + '</span> → ' + esc(pos(e.to).label) + '</div>'; }).join('') || '<div class="z-sm z-ter">' + (n.end ? 'Nothing: it ends the workflow' : 'Nowhere yet') + '</div>') +
          '<div style="margin-top:8px;display:flex;gap:6px">' + Button({ label: n.end ? 'Not an end' : 'Make it an end', size: 'sm', act: 'lctool', arg: 'end' }) + (LC.nodes[0] === n ? '' : Button({ label: 'Make it the start', size: 'sm', act: 'lctool', arg: 'entry', hint: 'E' })) + '</div>';
      }
      var slot = function (i, style) { return '<div class="zw-slot' + (S.sf === i ? ' focused' : '') + '" data-act="sfocus" data-arg="' + i + '" style="' + style + '"><div class="zw-slot-head">'; };
      var m = S.lcMode, hintText = m && m.type === 'rename' ? 'Type the name · ↵ keeps it · Esc leaves it as it was' : m && m.type === 'cond' ? 'Type the condition, like findings > 0 and approved = false, or otherwise · ↵ keeps it · Esc cancels' : m && m.type === 'connect' ? 'Connecting: arrows or a click choose where it goes · ↵ connects · Esc cancels' : lcIsEdge(sel) ? '↵ edit condition · O otherwise · I insert step · ⌥← ⌥→ reorder · ↑ ↓ ends · ⌫ delete · ⌘Z undo' : 'A add step · C connect · ↵ rename · E make start · ] arrows out · ⌫ delete · N next problem · ⌘Z undo',
        here = PR.list.filter(function (x) { return x.sel === sel; })[0] || PR.list[0], note = '<div class="z-gnote"><span class="z-ter z-sm">' + esc(hintText) + '</span>' + (here ? '<span class="z-sm warn" role="status">' + esc(here.msg) + (PR.list.length > 1 ? ' (+' + (PR.list.length - 1) + ' more, N jumps to the next)' : '') + ' Publishing waits until ' + (PR.list.length === 1 ? 'it is fixed' : 'they are fixed') + '.</span>' : '') + '</div>';
      return slot(1, 'flex:1') + slotTitle('lifecycle', fl.name) + '<span class="z-ter z-sm">' + (fl.dg ? 'Draft on revision ' + fl.rev : fl.rev ? 'Revision ' + fl.rev + ' · Published' : 'Draft') + '</span><span class="sp"></span>' + (fl.dg ? Button({ label: 'Discard draft', size: 'sm', variant: 'ghost', act: 'lcdiscard' }) : '') + Button({ label: 'Duplicate', size: 'sm', act: 'flowdup' }) + Button({ label: 'Publish', size: 'sm', variant: fl.dg || !fl.rev ? 'primary' : '', act: 'lcpub' }) + Button({ label: 'Preview run', size: 'sm', variant: 'ghost', act: 'toast', arg: 'Walks the graph on recorded observations' }) + '</div>' + GraphView(lcView()) + note + '</div>' +
        slot(2, 'flex:0 0 280px') + slotTitle('inspector', lcTitle) + '</div><div class="zw-slot-body" style="padding:12px">' + info + '</div></div>';
    }
    /* ---------- Settings page, drawn from SETTINGS ----------
       Each thing the keyboard can stop on registers itself in STOPS as it is drawn, so ↑↓ always follow what is on screen. */
    var STOPS = [], DEFS = {};
    SETTINGS.forEach(function (p) { (p.sections || []).forEach(function (s) { s.rows.forEach(function (r) { DEFS[r.k] = r; r.page = p; r.sec = s; if (!(r.k in SET)) SET[r.k] = clone(r.v !== undefined ? r.v : r.d !== undefined ? r.d : null); }); }); });
    var RUN = {}; /* async actions: path -> 'busy' | finished text */
    function sPath(p) { return String(p).split('#'); }
    function sDef(p) { var a = sPath(p), d = DEFS[a[0]]; return a.length < 3 ? d : d.f.filter(function (x) { return x.k === a[2]; })[0]; }
    function sGet(p) { var a = sPath(p); return a.length < 3 ? SET[a[0]] : (SET[a[0]][+a[1]] || {})[a[2]]; }
    function sPut(p, v) { var a = sPath(p); if (a.length < 3) SET[a[0]] = v; else SET[a[0]][+a[1]][a[2]] = v; if (p === 'theme') applyTheme(); }
    function same(a, b) { return JSON.stringify(a) === JSON.stringify(b); }
    function isChanged(r) { return r.d !== undefined && r.t !== 'secret' && r.t !== 'list' && !same(SET[r.k], r.d); }
    function optLabel(d, v) { var o = (d.o || []).filter(function (x) { return (Array.isArray(x) ? x[0] : x) === v; })[0]; return Array.isArray(o) ? o[1] : String(v); }
    function valueText(d, v) { if (d.t === 'switch') return v ? 'On' : 'Off'; if (d.t === 'int') return Number(v).toLocaleString('en-US') + (d.u ? (d.u.charAt(0) === '%' ? '' : ' ') + d.u : ''); if (d.t === 'agent' || d.t === 'order' || d.t === 'multi') return v && v.length ? v.join(', ') : 'None'; if (d.t === 'seg' || d.t === 'select') return optLabel(d, v); return v ? String(v) : d.ph || 'None'; }
    /* why a setting can't be changed right now, or null */
    function blocked(r) {
      var n = r.need || (r.sec && r.sec.need), o = r.off, v;
      if (n) { v = SET[n[0]]; var up = DEFS[n[0]]; if (!v || (up !== r && blocked(up))) return n[1]; }
      if (o) { if (Array.isArray(o[0])) { if (SET[o[0][0]] === o[0][1]) return o[1]; } else if (SET[o[0]]) return o[1]; }
      return null;
    }
    function shown(r) { return !r.show || SET[r.show[0]] === r.show[1]; }
    function stop(id, kind, html, cls) { STOPS.push({ id: id, kind: kind }); return '<div class="zs-row' + (cls ? ' ' + cls : '') + (S.sf && S.setSel === id ? ' cur' : '') + '" data-act="setsel" data-arg="' + esc(id) + '" data-stop="' + esc(id) + '">' + html + '</div>'; }
    function switchHtml(p, on, label, dis) { return '<button class="zs-sw' + (on ? ' on' : '') + '" role="switch" aria-checked="' + !!on + '" aria-label="' + esc(label) + '" data-act="stog" data-arg="' + esc(p) + '"' + (dis ? ' disabled' : '') + '><span class="w">' + (on ? 'On' : 'Off') + '</span><span class="tr"><span class="kn"></span></span></button>'; }
    function segHtml(p, d, v, dis) { return '<div class="zs-seg" role="radiogroup" aria-label="' + esc(d.l) + '">' + d.o.map(function (o) { var id = Array.isArray(o) ? o[0] : o, on = v === id; return '<button class="zs-opt' + (on ? ' on' : '') + '" role="radio" aria-checked="' + on + '" data-act="sseg" data-arg="' + esc(p + '|' + id) + '"' + (dis ? ' disabled' : '') + '>' + icon(on ? 'check' : '', 'zs-chk') + esc(Array.isArray(o) ? o[1] : o) + '</button>'; }).join('') + '</div>'; }
    function selHtml(p, label, text, dis) { return '<button class="zs-sel" aria-haspopup="listbox" aria-label="' + esc(label) + '" data-act="sopen" data-arg="' + esc(p) + '"' + (dis ? ' disabled' : '') + '><span>' + esc(text) + '</span>' + icon('chevD') + '</button>'; }
    function textHtml(p, d, v, dis, type) { return '<span class="zs-tw"><input id="zw-st-' + esc(p) + '" class="zs-text' + (d.t === 'path' || d.k === 'branch' ? ' mono' : '') + '" type="' + (type || 'text') + '" data-path="' + esc(p) + '" autocomplete="off" spellcheck="false" aria-label="' + esc(d.l) + '" placeholder="' + esc(d.ph || '') + '" value="' + esc(v || '') + '"' + (dis ? ' disabled' : '') + '><span class="z-int-msg" role="status"></span></span>'; }
    function control(p, d, v, dis) {
      if (d.t === 'switch') return switchHtml(p, v, d.l, dis);
      if (d.t === 'seg') return segHtml(p, d, v, dis);
      if (d.t === 'select') return selHtml(p, d.l, optLabel(d, v), dis);
      if (d.t === 'int') return dis ? '<span class="z-int dis">' + esc(valueText(d, v)) + '</span>' : IntegerField({ key: p, value: v, min: d.min, max: d.max, unit: d.u, label: d.l });
      if (d.t === 'text') return textHtml(p, d, v, dis);
      if (d.t === 'path') return textHtml(p, d, v, dis) + (dis ? '' : Button({ label: 'Choose…', size: 'sm', act: 'toast', arg: 'Opens the system’s file chooser' }));
      if (d.t === 'agent') return ['Provider', 'Model', 'Effort'].map(function (n, i) { return selHtml(p + '~' + i, d.l + ': ' + n.toLowerCase(), v[i], dis); }).join('');
      if (d.t === 'multi') return '<div class="zs-multi" role="group" aria-label="' + esc(d.l) + '">' + d.o.map(function (o) { var on = v.indexOf(o) >= 0; return '<button class="zs-tag' + (on ? ' on' : '') + '" role="checkbox" aria-checked="' + on + '" data-act="smulti" data-arg="' + esc(p + '|' + o) + '">' + icon(on ? 'check' : 'plus') + esc(o) + '</button>'; }).join('') + '</div>';
      if (d.t === 'secret') {
        if (S.secEdit === p) return textHtml(p, { l: d.l, t: 'text', ph: 'Paste it here' }, '', false, 'password') + Button({ label: 'Cancel', variant: 'ghost', size: 'sm', act: 'seccancel' });
        if (S.secDel === p) return '<span class="z-sm">Remove it? This can’t be undone.</span>' + Button({ label: 'Remove', variant: 'danger', size: 'sm', act: 'secgone', arg: p }) + Button({ label: 'Keep', size: 'sm', act: 'seccancel' });
        return (v ? '<span class="zs-ok">' + icon('check') + 'Stored</span>' + Button({ label: 'Replace', size: 'sm', act: 'secedit', arg: p, disabled: dis }) + Button({ label: 'Remove', variant: 'ghost', size: 'sm', act: 'secdel', arg: p, disabled: dis })
          : '<span class="z-ter z-sm">Not set</span>' + (d.get ? Button({ label: d.get, variant: 'ghost', size: 'sm', act: 'toast', arg: 'Opens a terminal running claude setup-token', disabled: dis }) : '') + Button({ label: 'Add', size: 'sm', act: 'secedit', arg: p, disabled: dis }));
      }
      if (d.t === 'vm') return !d.ask ? '' : S.secDel === p ? '<span class="z-sm">' + esc(d.ask) + '</span>' + Button({ label: d.go, variant: 'danger', size: 'sm', act: 'vmgone', arg: p }) + Button({ label: 'Cancel', size: 'sm', act: 'seccancel' }) : Button({ label: 'Delete…', size: 'sm', act: 'secdel', arg: p });
      if (d.t === 'action') { var r = RUN[p], busy = r === 'busy'; return '<span class="zs-st" role="status">' + (busy ? StatusIcon({ status: 'Working', tip: false }) + esc(d.busy) : esc(d.now ? (function () { var n = shortcutRows().filter(isChanged).length; return n ? n + ' changed' : 'All at their defaults'; })() : r || (sPath(p).length > 2 && v) || d.st || '')) + '</span>' + Button({ label: d.b, size: 'sm', act: 'sdo', arg: p, disabled: dis || busy || (d.now && !shortcutRows().some(isChanged)) }); }
      if (d.t === 'keys') {
        if (S.rec === p && S.clash) return '<span class="z-sm" role="status">' + keyHtml(S.clash.combo) + ' is used by “' + esc(S.clash.l) + '”</span>' + Button({ label: 'Use it here', size: 'sm', act: 'ktake', arg: p, title: S.clash.l + ' is left with no shortcut' }) + Button({ label: 'Keep', variant: 'ghost', size: 'sm', act: 'kcancel' });
        return '<button class="zs-keys' + (S.rec === p ? ' rec' : '') + '" data-act="krec" data-arg="' + p + '" aria-label="' + esc(d.l + ': ' + (v || 'no shortcut') + '. Change') + '">' + (S.rec === p ? '<span role="status">' + esc(S.recMsg || (d.fam ? 'Hold keys, press an arrow' : 'Press the keys')) + '</span>' : v ? keyHtml(v) : '<span class="z-ter">None</span>') + '</button>';
      }
      if (d.t === 'info') return '<span class="zs-path">' + esc(d.v) + '</span>' + Button({ label: d.b, variant: 'ghost', size: 'sm', act: 'toast', arg: 'Opens ' + d.v });
      return '';
    }
    /* ---------- shortcuts: one remap in front of the built-in keys ---------- */
    var replay = false;
    function shortcutRows() { return Object.keys(DEFS).map(function (k) { return DEFS[k]; }).filter(function (r) { return r.t === 'keys'; }); }
    function keyParts(v) { var m = /^([⌘⌃⌥⇧]*)(.*)$/.exec(v); return m[1].split('').concat(m[2].trim() ? [m[2].trim()] : []); }
    function keyHtml(v) { return keyParts(v).map(function (x) { return '<span class="z-kbd">' + esc(x) + '</span>'; }).join(''); }
    function comboOf(e) {
      if (/^(Meta|Control|Alt|Shift|CapsLock|Dead)$/.test(e.key) && !/^(Key|Digit)/.test(e.code || '')) return null;
      var arrow = /^Arrow/.test(e.key), c = e.code || '', n = /^Key/.test(c) ? c.slice(3) : /^Digit/.test(c) ? c.slice(5) : { Enter: '↵', Backspace: '⌫', Delete: '⌦', ' ': 'Space', Tab: '⇥', Escape: 'Esc' }[e.key] || (e.key.length === 1 ? e.key.toUpperCase() : e.key);
      return { mods: (e.metaKey ? '⌘' : '') + (e.ctrlKey ? '⌃' : '') + (e.altKey ? '⌥' : '') + (e.shiftKey ? '⇧' : ''), name: arrow ? ' arrows' : n, arrow: arrow, id: (e.metaKey ? '⌘' : '') + (e.ctrlKey ? '⌃' : '') + (e.altKey ? '⌥' : '') + (e.shiftKey ? '⇧' : '') + (arrow ? ' arrows' : n) };
    }
    var RESERVED = { '⌘Q': 1, '⌘H': 1, '⌘M': 1, '⌘W': 1, '⌘C': 1, '⌘V': 1, '⌘X': 1, '⌘A': 1 };
    function record(e) {
      var r = DEFS[S.rec], c = comboOf(e); if (!c) return;
      S.recMsg = '';
      if (c.name === 'Esc') { S.rec = S.clash = null; return; }
      if (S.clash) { if (c.id === '↵') settingsAct('ktake', S.rec); return; }
      if (c.id === '⌫') { sPut(S.rec, ''); S.rec = null; return; }
      if (!!r.fam !== c.arrow) { S.recMsg = r.fam ? 'Use an arrow key' : 'Arrows move between things'; return; }
      if (!/[⌘⌃]/.test(c.mods) && !/^F\d+$/.test(c.name)) { S.recMsg = 'Add ⌘ or ⌃'; return; }
      if (RESERVED[c.id]) { S.recMsg = c.id + ' belongs to macOS'; return; }
      var o = shortcutRows().filter(function (x) { return x !== r && SET[x.k] === c.id; })[0];
      if (o) { S.clash = { combo: c.id, l: o.l, k: o.k }; return; }
      sPut(S.rec, c.id); S.rec = null;
    }
    function keyEvent(v, e) {
      var p = keyParts(v), n = p[p.length - 1], has = function (m) { return p.indexOf(m) >= 0; }, key = n === 'arrows' ? e.key : n === '↵' ? 'Enter' : n.length === 1 && !has('⇧') ? n.toLowerCase() : n;
      return new KeyboardEvent('keydown', { key: key, code: n === 'arrows' ? e.code : /^[A-Z]$/.test(n) ? 'Key' + n : '', metaKey: has('⌘'), ctrlKey: has('⌃'), altKey: has('⌥'), shiftKey: has('⇧'), bubbles: true, cancelable: true });
    }
    function remap(e) {
      if (replay) return; function eat() { e.preventDefault(); e.stopImmediatePropagation(); }
      if (S.rec) { eat(); record(e); render(); el.focus(); return; }
      var c = comboOf(e); if (!c) return; var rows = shortcutRows(), r = rows.filter(function (x) { return SET[x.k] === c.id; })[0];
      if (!r) { if (rows.some(function (x) { return x.d === c.id; })) eat(); return; }
      if (r.d === c.id) return;
      eat();
      if (r.d) { replay = true; try { e.target.dispatchEvent(keyEvent(r.d, e)); } finally { replay = false; } return; }
      if (S.palette || S.menu || S.help) return;
      var cmd = paletteEntries().cmds.filter(function (x) { return x.name === r.run; })[0]; if (!cmd) { toast(r.l + ' isn’t available here'); render(); return; }
      cmd.run(); render(); if (!S.palette) el.focus();
    }
    el.addEventListener('keydown', remap, true);
    el.addEventListener('mousedown', function (e) { if (S.rec && !e.target.closest('[data-act="krec"],[data-act="ktake"],[data-act="kcancel"]')) { S.rec = S.clash = null; S.recMsg = ''; later(); } }, true);
    /* hints follow the shortcut in use, wherever they are written */
    function keyHints() {
      var ch = shortcutRows().filter(function (r) { return r.d && SET[r.k] !== r.d; }); if (!ch.length) return;
      var map = {}; ch.forEach(function (r) { map[r.d] = SET[r.k]; });
      var re = new RegExp(Object.keys(map).sort(function (a, b) { return b.length - a.length; }).map(function (x) { return '(?<![⌘⌃⌥⇧])' + x + '(?![A-Za-z0-9])'; }).join('|'), 'g');
      function sw(t, paren) { if (paren) t = t.replace(/ \(([^()]*)\)/g, function (all, x) { return map[x] === '' ? '' : all; }); return t.replace(re, function (x) { return map[x] || 'None'; }); }
      el.querySelectorAll('[title]').forEach(function (n) { n.title = sw(n.title, true); });
      var w = document.createTreeWalker(el, NodeFilter.SHOW_TEXT, { acceptNode: function (n) { return n.parentNode.closest('.zs-page,.zc-user,.zc-agent,textarea') ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT; } }), n;
      while ((n = w.nextNode())) { re.lastIndex = 0; if (re.test(n.data)) { re.lastIndex = 0; if (map[n.data] === '' && n.parentNode.closest('.zw-search')) n.parentNode.hidden = true; else n.data = sw(n.data); } }
    }
    function labelHtml(d, help) { return '<div class="zs-l"><div>' + esc(d.l) + '</div>' + (help ? '<div class="z-ter z-sm">' + help + '</div>' : '') + '</div>'; }
    function rowHtml(r, where) {
      if (!shown(r)) return '';
      if (r.t === 'list') return listHtml(r, where);
      if (r.t === 'order') return (where ? '<div class="zs-row head">' + labelHtml(r, '<span class="zs-where">' + esc(where) + '</span>' + esc(r.h)) + '</div>' : '') + orderHtml(r);
      var why = blocked(r), v = SET[r.k], help = why ? esc(why) : esc(r.h || '');
      if (!why && r.eg && v) help += '<span class="zs-eg">' + esc(r.eg(v)) + '</span>';
      var back = !why && isChanged(r) ? Button({ icon: 'undo', variant: 'ghost', size: 'sm icon', act: 'sreset', arg: r.k, title: 'Back to the default: ' + valueText(r, r.d) }) : '';
      return stop(r.k, r.t, labelHtml({ l: r.l }, (where ? '<span class="zs-where">' + esc(where) + '</span>' : '') + (r.warn && !why ? '<span class="zs-warn">' + icon('alert') + '</span>' : '') + help) + '<div class="zs-c">' + back + control(r.k, r, v, !!why) + '</div>', (why ? 'dis' : '') + (r.t === 'multi' || r.t === 'agent' ? ' wide' : ''));
    }
    function listHtml(r, where) {
      var own = r.sec.rows.length === 1, why = blocked(r), v = SET[r.k], out = '';
      if (!own || where) out += '<div class="zs-row head">' + labelHtml(r, (where ? '<span class="zs-where">' + esc(where) + '</span>' : '') + esc(why || r.h)) + '</div>';
      out += v.map(function (it, i) {
        var id = r.k + '#' + i, open = S.setOpen === id;
        var sum = r.sum.map(function (k) { var d = r.f.filter(function (x) { return x.k === k; })[0], x = it[k]; return d && d.t === 'secret' ? (x ? 'Token stored' : 'No token') : d && d.t === 'int' ? d.l + ' ' + x : x; }).filter(Boolean);
        var h = stop(id, 'item', '<span class="zs-tri">' + icon(open ? 'chevD' : 'chevR') + '</span><div class="zs-l"><div' + (it[r.name] ? '' : ' class="z-ter"') + '>' + esc(it[r.name] || 'New ' + r.one) + '</div></div><div class="zs-c z-ter z-sm zs-sum">' + sum.map(esc).join(' · ') + '</div>', 'item' + (open ? ' open' : ''));
        if (open) h += '<div class="zs-form">' + r.f.map(function (d) {
          if (d.when && it[d.when[0]] !== d.when[1]) return ''; if (d.unless && it[d.unless[0]] === d.unless[1]) return '';
          var p = id + '#' + d.k; return stop(p, d.t, labelHtml(d, esc(d.h || '')) + '<div class="zs-c">' + control(p, d, it[d.k] === undefined ? d.d : it[d.k], !!why) + '</div>', 'field');
        }).join('') + stop(id + '#-', 'del', '<div class="zs-l z-ter z-sm">' + (it.used ? 'Used by ' + esc(it.used) + '. Removing it asks what to do with their worktrees and sandboxes first.' : '') + '</div><div class="zs-c">' + Button({ label: 'Remove ' + r.one, variant: 'ghost', size: 'sm', icon: 'x', act: 'sdel', arg: id }) + '</div>', 'field') + '</div>';
        return h;
      }).join('');
      return out + stop(r.k + '#+', 'add', Button({ label: 'Add ' + r.one, size: 'sm', variant: 'ghost', icon: 'plus', act: 'sadd', arg: r.k, disabled: !!why }) + (v.length ? '' : '<span class="z-ter z-sm">None yet</span>'), 'add');
    }
    function orderHtml(r) {
      var v = SET[r.k], rest = r.o.filter(function (x) { return v.indexOf(x) < 0; });
      return (v.length ? '' : '<div class="zs-row head"><div class="zs-l z-sm">' + icon('alert') + ' No provider: agents can’t start until you add one.</div></div>') + v.map(function (x, i) { return stop(r.k + '#' + i, 'prov', '<span class="zs-n">' + (i + 1) + '</span><div class="zs-l"><div>' + esc(x) + '</div></div><div class="zs-c">' +
        Button({ icon: 'up', variant: 'ghost', size: 'sm icon', act: 'smove', arg: r.k + '#' + i + '|-1', title: 'Move up (⇧↑)', disabled: !i }) + Button({ icon: 'chevD', variant: 'ghost', size: 'sm icon', act: 'smove', arg: r.k + '#' + i + '|1', title: 'Move down (⇧↓)', disabled: i === v.length - 1 }) + Button({ icon: 'x', variant: 'ghost', size: 'sm icon', act: 'sunuse', arg: r.k + '#' + i, title: 'Stop using ' + x + ' (⌫)' }) + '</div>', 'item'); }).join('') +
        (rest.length ? stop(r.k + '#+', 'addprov', rest.map(function (x) { return Button({ label: x, size: 'sm', variant: 'ghost', icon: 'plus', act: 'suse', arg: r.k + '|' + x }); }).join(''), 'add') : '');
    }
    function sectionHtml(p, s, si) {
      var rows = s.rows.filter(shown), id = p.id + '/' + si, open = !s.adv || (S.setAdv || {})[id], changed = s.adv ? rows.filter(isChanged).length : 0;
      var head = s.adv ? stop('>' + id, 'adv', '<span class="zs-tri">' + icon(open ? 'chevD' : 'chevR') + '</span><div class="zs-l"><div>' + esc(s.title) + '</div></div><div class="zs-c z-ter z-sm">' + (changed ? changed + ' changed · ' : '') + rows.length + (rows.length === 1 ? ' setting' : ' settings') + '</div>', 'adv') : s.title ? '<h3 class="zs-h">' + esc(s.title) + '</h3>' : '';
      var note = s.note && open ? '<div class="zs-note z-ter z-sm">' + esc(s.note) + '</div>' : '';
      var body = open ? rows.map(function (r) { return rowHtml(r); }).join('') : '';
      return '<section class="zs-sec' + (s.adv ? ' adv' : '') + '">' + (s.adv ? '<div class="zs-card">' + head + note + body + '</div>' : head + note + '<div class="zs-card">' + body + '</div>') + '</section>';
    }
    function setHits(q) {
      var w = q.toLowerCase().split(/\s+/).filter(Boolean), out = [];
      SETTINGS.forEach(function (p) { (p.sections || []).forEach(function (s) { s.rows.forEach(function (r) { var t = [p.title, s.title, r.l, r.h].concat((r.f || []).map(function (f) { return f.l; }), (r.o || []).map(function (o) { return Array.isArray(o) ? o[1] : o; })).join(' ').toLowerCase(); if (shown(r) && w.every(function (x) { return t.indexOf(x) >= 0; })) out.push(r); }); }); });
      return out;
    }
    function changedRows() { var out = []; Object.keys(DEFS).forEach(function (k) { if (isChanged(DEFS[k])) out.push(DEFS[k]); }); return out; }
    function resultsHtml(rows, none) { return rows.length ? '<section class="zs-sec"><div class="zs-card">' + rows.map(function (r) { return rowHtml(r, r.page.title + (r.sec.title && r.sec.title !== r.l ? ' › ' + r.sec.title : '')); }).join('') + '</div></section>' : '<div class="z-sec" style="padding:32px 0">' + none + '</div>'; }
    function settingsPages() { var out = []; SETTINGS.forEach(function (p) { if (p.flows) flows().forEach(function (f) { out.push('flow:' + f.id); }); else out.push(p.id); }); return out.concat(['changed']); }
    function settingsPage() { return S.page === 'flow' ? 'flow:' + curFlow().id : S.page; }
    function openPage(p) { S.setQ = ''; S.setOpen = S.secEdit = S.secDel = null; S.setSel = null; S.setTop = 0; if (p.indexOf('flow:')) S.page = p; else { S.page = 'flow'; if (S.flow !== p.slice(5)) openFlow(p.slice(5)); } }
    function showSetting(k) { var r = DEFS[k]; openSettings(r.page.id); openPage(r.page.id); if (r.sec.adv) (S.setAdv = S.setAdv || {})[r.page.id + '/' + r.page.sections.indexOf(r.sec)] = true; S.sf = 1; S.setSel = r.t === 'list' ? k + (SET[k].length ? '#0' : '#+') : r.t === 'order' ? k + '#0' : k; }
    function afterSettings(keep, top, navTop) {
      var pg = el.querySelector('.zs-page'), nv = el.querySelector('.zs-navs'); if (pg) pg.scrollTop = top; if (nv) nv.scrollTop = navTop;
      if (S.setFocus) { S.setFocus = false; var nf = el.querySelector('.zs-form .zs-text'); if (nf) { nf.focus(); return; } }
      if (S.secEdit) { var se = document.getElementById('zw-st-' + S.secEdit); if (se && !(keep && keep.id === se.id)) { se.focus(); return; } }
      if (keep && /^zw-(set-q|st-|int-)/.test(keep.id) && !S.palette) { var k = document.getElementById(keep.id); if (k && el.contains(k)) { k.value = keep.v; k.focus(); k.setSelectionRange(keep.s, keep.e); } }
      var c = el.querySelector('.zs-row.cur'); if (c && S.setSeen !== S.setSel) { S.setSeen = S.setSel; var b = pg.getBoundingClientRect(), r = c.getBoundingClientRect(); if (r.top < b.top + 8) pg.scrollTop -= b.top + 48 - r.top; else if (r.bottom > b.bottom - 8) pg.scrollTop += r.bottom - b.bottom + 48; }
      var on = nv && nv.querySelector('.zs-nav.on'); if (on && on.scrollIntoViewIfNeeded) on.scrollIntoViewIfNeeded(false);
    }
    function renderSettings() {
      var q = (S.setQ || '').trim(), hits = q ? setHits(q) : null, flow = !hits && S.page === 'flow', group = '';
      var page = SETTINGS.filter(function (p) { return p.id === S.page; })[0], nc = changedRows().length; STOPS = [];
      var nav = '<div class="zs-find">' + icon('search') + '<input id="zw-set-q" type="text" placeholder="Find a setting" aria-label="Find a setting" autocomplete="off" spellcheck="false" value="' + esc(S.setQ || '') + '">' + (S.setQ ? '' : '<span class="z-kbd">/</span>') + '</div>' +
        SETTINGS.map(function (p) {
          var h = p.group !== group ? '<div class="zs-head z-label">' + p.group + '</div>' : ''; group = p.group;
          if (p.flows) return h + '<div class="zs-sub"><span>Workflows</span><span class="sp"></span>' + Button({ icon: 'plus', variant: 'ghost', size: 'sm icon', act: 'flownew', title: 'New workflow' }) + '</div>' + flows().map(function (f) { return '<div class="zs-nav in' + (flow && f === curFlow() ? ' on' : '') + '" data-act="page" data-arg="flow:' + f.id + '"><span class="ttl">' + esc(f.name) + '</span><span class="z-ter z-sm">' + (f.dg ? 'Rev ' + f.rev + ' · draft' : f.rev ? 'Rev ' + f.rev : 'Draft') + '</span></div>'; }).join('');
          var n = hits ? hits.filter(function (r) { return r.page === p; }).length : 0;
          return h + '<div class="zs-nav' + (!hits && S.page === p.id ? ' on' : '') + (hits && !n ? ' dim' : '') + '" data-act="page" data-arg="' + p.id + '"><span class="ttl">' + p.title + '</span>' + (n ? '<span class="z-ter z-sm">' + n + '</span>' : '') + '</div>';
        }).join('') + '<div class="z-sep"></div><div class="zs-nav' + (!hits && S.page === 'changed' ? ' on' : '') + '" data-act="page" data-arg="changed"><span class="ttl">Changed from default</span><span class="z-ter z-sm">' + nc + '</span></div>';
      var title, inner;
      if (hits) { title = 'Settings matching “' + q + '”'; inner = resultsHtml(hits, 'No setting matches “' + esc(q) + '”.'); }
      else if (S.page === 'changed') { title = 'Changed from default'; inner = '<p class="zs-about">Every setting you have moved off its default, wherever it lives.</p>' + resultsHtml(changedRows(), 'Everything is at its default.'); }
      else if (page && !flow) { title = page.title; inner = '<p class="zs-about">' + esc(page.about) + '</p>' + page.sections.map(function (s, i) { return sectionHtml(page, s, i); }).join(''); }
      if (!flow && S.sf && !STOPS.some(function (s) { return s.id === S.setSel; }) && STOPS.length) { S.setSel = STOPS[0].id; return renderSettings(); }
      return '<div class="zw-slot' + (S.sf === 0 ? ' focused' : '') + '" data-act="sfocus" data-arg="0" style="flex:none;width:232px"><div class="zw-slot-head">' + slotTitle('settings', 'Settings') + '<span class="sp"></span>' + Button({ icon: 'x', variant: 'ghost', size: 'sm icon', act: 'settings', title: 'Close settings (Esc)' }) + '</div><div class="zw-slot-body zs-navs">' + nav + '</div></div>' +
        (flow ? renderLifecycle() : '<div class="zw-slot' + (S.sf ? ' focused' : '') + '" data-act="sfocus" data-arg="1" style="flex:1"><div class="zw-slot-head">' + slotTitle('settings', title) + '</div><div class="zw-slot-body zs-page"><div class="zs-in">' + inner + '</div></div></div>') + (hasKeys() ? renderKeysSlot(null) : '');
    }
    function agentOpts(p) { var a = p.split('~'), v = SET[a[0]]; return +a[1] === 0 ? PROVIDERS : +a[1] === 1 ? AGENT_MODELS[v[0]] : EFFORTS[v[0]] || EFFORTS.other; }
    function setOpts(p) { return p.indexOf('~') > 0 ? agentOpts(p) : sDef(p).o; }
    function setOptNow(p) { if (p.indexOf('~') > 0) { var a = p.split('~'); return SET[a[0]][+a[1]]; } var v = sGet(p); return v === undefined ? sDef(p).d : v; }
    function pickOpt(p, x) {
      if (p.indexOf('~') < 0) { sPut(p, x); return; }
      var a = p.split('~'), v = SET[a[0]].slice(), i = +a[1]; v[i] = x;
      if (i === 0) { if (AGENT_MODELS[x].indexOf(v[1]) < 0) v[1] = x === 'Claude' ? 'Default' : 'Sonnet tier'; if ((EFFORTS[x] || EFFORTS.other).indexOf(v[2]) < 0) v[2] = x === 'Claude' ? 'Auto' : 'Medium'; }
      SET[a[0]] = v;
    }
    function openOpts(p) { var t = el.querySelector('[data-act="sopen"][data-arg="' + p + '"]'); if (!t || t.disabled) return; var r = t.getBoundingClientRect(), b = el.getBoundingClientRect(), o = setOpts(p), h = o.length * 28 + 10, y = r.bottom - b.top + 4; if (y + h > b.height - 30) y = Math.max(8, r.top - b.top - h - 4); S.menu = { kind: 'opts', path: p, x: Math.min(r.left - b.left, b.width - 232), y: y, i: Math.max(0, o.findIndex(function (x) { return (Array.isArray(x) ? x[0] : x) === setOptNow(p); })) }; }
    function runAction(p) {
      var d = sDef(p); RUN[p] = 'busy'; render();
      setTimeout(function () { RUN[p] = d.done; if (sPath(p).length > 2 && SET[sPath(p)[0]][+sPath(p)[1]]) { if (d.k === 'signed') sPut(p, d.done); } if (d.log) note(d.log); render(); }, 1800);
    }
    function saveSecret(p) { var d = sDef(p), a = sPath(p), had = sGet(p); S.secEdit = null; sPut(p, true); note((had ? 'Replaced' : 'Added') + ' the ' + (a.length > 2 ? (SET[a[0]][+a[1]][DEFS[a[0]].name] || DEFS[a[0]].one) + ' ' + d.l.toLowerCase() : d.l + ' secret')); }
    function commitText(p, v) {
      var d = sDef(p); v = v.trim();
      if (S.secEdit === p) { if (!v) return 'Paste the secret, or cancel'; if (/\s/.test(v)) return 'It can’t contain spaces'; saveSecret(p); return ''; }
      if (d.re && !new RegExp(d.re).test(v)) return d.msg; if (v === (sGet(p) || '')) return '';
      var a = sPath(p); if (a.length > 2 && DEFS[a[0]].name === a[2]) { if (!v) return 'Give it a name'; if (SET[a[0]].some(function (x, i) { return i !== +a[1] && (x[a[2]] || '').toLowerCase() === v.toLowerCase(); })) return 'Already in the list'; }
      sPut(p, v); return '';
    }
    function bindSettings() {
      el.querySelectorAll('.zs-text').forEach(function (inp) {
        var p = inp.getAttribute('data-path'), msg = inp.nextSibling, orig = inp.value, done = false;
        function finish(back) { if (done) return true; var m = back ? '' : inp.value === orig && S.secEdit !== p ? '' : commitText(p, inp.value); if (m) { msg.textContent = m; inp.classList.add('bad'); return false; } done = true; if (back) { inp.value = orig; if (S.secEdit === p) S.secEdit = null; } return true; }
        inp.addEventListener('input', function () { msg.textContent = ''; inp.classList.remove('bad'); });
        inp.addEventListener('keydown', function (e) { if (e.key === 'F1') return; e.stopPropagation(); if (e.key === 'Enter' || e.key === 'Escape') { e.preventDefault(); if (finish(e.key === 'Escape')) { el.focus(); render(); } } });
        inp.addEventListener('focus', function () { var s = inp.closest('[data-stop]'); if (s) { S.setSel = s.getAttribute('data-stop'); S.sf = 1; } });
        inp.addEventListener('blur', function () { if (!done && inp.isConnected && S.secEdit !== p && finish()) later(); });
      });
      var q = el.querySelector('#zw-set-q'); if (!q) return;
      q.addEventListener('input', function () { S.setQ = q.value; S.setSel = null; S.setTop = 0; render(); });
      q.addEventListener('keydown', function (e) { if (e.key === 'F1' || ((e.metaKey || e.ctrlKey) && e.key !== 'z')) return; e.stopPropagation(); if (e.key === 'Escape') { e.preventDefault(); if (S.setQ) S.setQ = ''; else { el.focus(); } render(); } else if (e.key === 'ArrowDown' || e.key === 'Enter') { e.preventDefault(); if (STOPS.length || S.page !== 'flow') { S.sf = 1; S.setSel = null; } el.focus(); render(); } });
    }
    /* a click that also ends an edit must still reach its target, so the redraw waits for the pointer to come up */
    var ptrDown = false, owed = false;
    window.addEventListener('pointerdown', function () { ptrDown = true; }, true);
    window.addEventListener('pointerup', function () { setTimeout(function () { ptrDown = false; if (owed) { owed = false; render(); } }, 0); }, true);
    function later() { if (ptrDown) owed = true; else render(); }
    function stopAct(id) {
      var s = STOPS.filter(function (x) { return x.id === id; })[0]; if (!s) return; var row = el.querySelector('.zs-row.cur'), f = row && row.querySelector('input:not([disabled])');
      if (s.kind === 'int' || s.kind === 'text' || s.kind === 'path') { if (f) f.focus(); return; }
      if (s.kind === 'select') { openOpts(id); render(); return; } if (s.kind === 'agent') { openOpts(id + '~0'); render(); return; }
      if (s.kind === 'keys') { settingsAct('krec', id); render(); return; }
      if (s.kind === 'seg') { stepSeg(id, 1); render(); return; }
      if (s.kind === 'secret' && S.secEdit === id && f) { f.focus(); return; }
      var b = s.kind === 'item' || s.kind === 'adv' ? row : s.kind === 'prov' || s.kind === 'multi' ? null : row && row.querySelector('button:not([disabled])'); if (b) b.click();
      if (s.kind === 'secret' && S.secEdit) { var ni = el.querySelector('.zs-row.cur input'); if (ni) ni.focus(); }
    }
    function stepSeg(p, by) { var d = sDef(p), o = d.o.map(function (x) { return Array.isArray(x) ? x[0] : x; }), v = sGet(p); if (DEFS[p] && blocked(DEFS[p])) return; sPut(p, o[(o.indexOf(v === undefined ? d.d : v) + by + o.length) % o.length]); }
    function settingsAct(a, arg) {
      var i = arg ? arg.lastIndexOf('|') : -1, p = i < 0 ? arg : arg.slice(0, i), x = i < 0 ? null : arg.slice(i + 1), pa = p ? sPath(p) : [], v;
      if (p) { S.sf = 1; S.setSel = p.split('~')[0]; }
      switch (a) {
        case 'stog': v = sGet(p); sPut(p, !(v === undefined ? sDef(p).d : v)); break;
        case 'sseg': sPut(p, x); break;
        case 'smulti': v = SET[p]; SET[p] = DEFS[p].o.filter(function (o) { return o === x ? v.indexOf(o) < 0 : v.indexOf(o) >= 0; }); break;
        case 'sopen': openOpts(p); break;
        case 'spick': S.menu = null; pickOpt(p, x); break;
        case 'sreset': sPut(p, clone(DEFS[p].d)); break;
        case 'sdo': if (p === 'keysReset') shortcutRows().forEach(function (x) { SET[x.k] = x.d; }); else runAction(p); break;
        case 'krec': S.rec = S.rec === p ? null : p; S.clash = null; S.recMsg = ''; break;
        case 'kcancel': S.rec = S.clash = null; break;
        case 'ktake': if (S.clash) { SET[S.clash.k] = ''; sPut(p, S.clash.combo); } S.rec = S.clash = null; break;
        case 'secedit': S.secEdit = p; S.secDel = null; break;
        case 'secdel': S.secDel = p; S.secEdit = null; break;
        case 'seccancel': S.secEdit = S.secDel = null; break;
        case 'vmgone': S.secDel = null; sPut(p, false); note('Deleted ' + sDef(p).l); break;
        case 'secgone': S.secDel = null; sPut(p, false); note('Removed the ' + (pa.length > 2 ? SET[pa[0]][+pa[1]][DEFS[pa[0]].name] + ' ' : '') + sDef(p).l + ' secret'); break;
        case 'sadd': v = {}; DEFS[p].f.forEach(function (f) { if (f.d !== undefined) v[f.k] = f.d; }); SET[p] = SET[p].concat([v]); S.setOpen = p + '#' + (SET[p].length - 1); S.setSel = S.setOpen + '#' + DEFS[p].name; S.setFocus = true; break;
        case 'sdel': S.setOpen = null; DEFS[pa[0]].f.forEach(function (f) { var it = SET[pa[0]][+pa[1]]; if (f.t === 'secret' && it[f.k]) (S.keptSecrets = S.keptSecrets || {})[pa[0] + '/' + it[DEFS[pa[0]].name]] = true; }); SET[pa[0]] = SET[pa[0]].filter(function (_, n) { return n !== +pa[1]; }); S.setSel = pa[0] + '#' + (SET[pa[0]].length ? Math.max(0, +pa[1] - 1) : '+'); break;
        case 'smove': v = SET[pa[0]].slice(); var to = +pa[1] + +x; if (!v[to]) break; v.splice(to, 0, v.splice(+pa[1], 1)[0]); SET[pa[0]] = v; S.setSel = pa[0] + '#' + to; break;
        case 'sunuse': SET[pa[0]] = SET[pa[0]].filter(function (_, n) { return n !== +pa[1]; }); S.setSel = pa[0] + '#' + (SET[pa[0]].length ? Math.max(0, +pa[1] - 1) : '+'); break;
        case 'suse': SET[p] = SET[p].concat([x]); S.setSel = p + '#' + (SET[p].length - 1); break;
      }
    }
    function pickStop(id) { S.sf = 1; S.setSel = id; var s = STOPS.filter(function (x) { return x.id === id; })[0]; if (s && s.kind === 'item') S.setOpen = S.setOpen === id ? null : id; if (s && s.kind === 'adv') { S.setAdv = S.setAdv || {}; S.setAdv[id.slice(1)] = !S.setAdv[id.slice(1)]; } }
    function settingsKey(e, k, id) {
      /* Esc inside the graph steps back (connecting, an arrow) before it closes Settings */
      if (k === 'Escape' && S.page === 'flow' && S.sf === 1 && !S.setQ && (S.lcMode || lcIsEdge(S.lcSel))) { e.preventDefault(); lcKey(e); return; }
      if (k === '/') { e.preventDefault(); S.sf = 0; render(); el.querySelector('#zw-set-q').focus(); return; }
      if (k === 'Escape') { e.preventDefault(); if (S.secEdit || S.secDel) S.secEdit = S.secDel = null; else if (S.setOpen) { S.setSel = S.setOpen; S.setOpen = null; } else if (S.setQ) S.setQ = ''; else { closeSettings(); } render(); el.focus(); return; }
      if (k === '?') { S.help = true; render(); return; }
      if (S.sf === 0) {
        if (k === 'ArrowDown' || k === 'ArrowUp') { e.preventDefault(); var pgs = settingsPages(), np = pgs[pgs.indexOf(settingsPage()) + (k === 'ArrowDown' ? 1 : -1)]; if (np) openPage(np); render(); }
        else if (k === 'ArrowRight' || k === 'Enter') { e.preventDefault(); S.sf = 1; render(); }
        return;
      }
      if (S.page === 'flow' && !S.setQ) { if (S.sf === 1 && (lcKey(e) || graphKey(e, lcView(), GV, function (n) { S.lcSel = n; render(); }))) e.preventDefault(); return; }
      var i = STOPS.findIndex(function (s) { return s.id === S.setSel; }), s = STOPS[i]; if (!s) return;
      if (s.kind === 'prov' && e.shiftKey && (k === 'ArrowUp' || k === 'ArrowDown')) { e.preventDefault(); settingsAct('smove', s.id + '|' + (k === 'ArrowUp' ? -1 : 1)); render(); return; }
      if (k === 'ArrowDown' || k === 'ArrowUp') { e.preventDefault(); var n = STOPS[i + (k === 'ArrowDown' ? 1 : -1)]; if (n) S.setSel = n.id; render(); return; }
      if (k === 'Home' || k === 'End') { e.preventDefault(); S.setSel = STOPS[k === 'Home' ? 0 : STOPS.length - 1].id; render(); return; }
      if (k === 'ArrowLeft' || k === 'ArrowRight') {
        e.preventDefault(); var by = k === 'ArrowRight' ? 1 : -1;
        if (s.kind === 'seg') stepSeg(s.id, by);
        else if (s.kind === 'item' || s.kind === 'adv') { var op = s.kind === 'item' ? S.setOpen === s.id : (S.setAdv || {})[s.id.slice(1)]; if (!!op !== (by > 0)) pickStop(s.id); else if (by < 0) S.sf = 0; }
        else if (by < 0) S.sf = 0;
        render(); return;
      }
      if (s.kind === 'prov' && (k === 'Backspace' || k === 'Delete')) { e.preventDefault(); settingsAct('sunuse', s.id); render(); return; }
      if (s.kind === 'item' && (k === 'Backspace' || k === 'Delete')) { e.preventDefault(); settingsAct('sdel', s.id); render(); return; }
      if (s.kind === 'keys' && (k === 'Backspace' || k === 'Delete')) { e.preventDefault(); sPut(s.id, ''); render(); return; }
      if (k === 'Enter' || k === ' ') { e.preventDefault(); stopAct(s.id); }
    }
    function settingsHelp(sec) {
      if (S.sf === 0) { sec('Pages', [['↑ ↓', 'Previous or next page'], ['→', 'Go to its settings'], ['/', 'Find a setting']]); return 'pages'; }
      if (S.page === 'flow' && !S.setQ) { sec(S.sf === 1 ? 'Graph' : 'Step', S.sf === 1 ? (lcIsEdge(S.lcSel) ? [['↵', 'Type its condition'], ['O', 'Otherwise, or a condition'], ['I', 'Insert a step in it'], ['⌥← / ⌥→', 'Try it earlier or later'], ['↑ / ↓', 'To its start or its end'], ['⌫', 'Delete the route']] : [['A', 'Add a step after this one'], ['C', 'Connect it (arrows, then ↵)'], ['↵', 'Rename'], ['E', 'Make it the start'], ['] [', 'Select its routes out'], ['⌫', 'Delete the step']]).concat([['N', 'Next problem'], ['← → ↑ ↓', 'Go to the step that way'], ['+ / −', 'Zoom'], ['F', 'Fit the whole graph'], ['⇧ arrows', 'Pan']]) : []); return S.sf === 1 ? 'graph' : 'step'; }
      var s = STOPS.filter(function (x) { return x.id === S.setSel; })[0] || {}, d = s.id && DEFS[s.id] || (s.id && sPath(s.id).length > 2 && sDef(s.id)) || null, name = d ? d.l : s.kind === 'item' ? 'List entry' : s.kind === 'prov' ? 'Provider' : s.kind === 'adv' ? 'More settings' : 'Setting';
      var enter = { switch: 'Turn on or off', seg: 'Next choice', select: 'Open the choices', agent: 'Choose the provider', int: 'Edit the number', text: 'Edit the text', path: 'Edit the path', secret: 'Add or replace it', action: 'Run it', keys: 'Record a new shortcut', item: 'Open or close it', adv: 'Show or hide them', add: 'Add one', addprov: 'Add the first one', del: 'Remove it', info: 'Show the folder' }[s.kind];
      sec(name, [['↑ ↓', 'Previous or next setting'], s.kind === 'seg' ? ['← →', 'Change the choice'] : s.kind === 'item' || s.kind === 'adv' ? ['→ / ←', 'Open or close'] : ['←', 'Back to the pages'], enter ? ['↵', enter] : null, s.kind === 'prov' ? ['⇧↑ / ⇧↓', 'Move it up or down'] : null, s.kind === 'prov' ? ['⌫', 'Stop using it'] : s.kind === 'item' ? ['⌫', 'Remove it'] : s.kind === 'keys' ? ['⌫', 'Remove the shortcut'] : null, ['/', 'Find a setting']]);
      return name.toLowerCase();
    }
    function describeSet(b, a) {
      var k = Object.keys(a).filter(function (x) { return !same(a[x], b[x]); })[0], r = DEFS[k]; if (!r) return 'Changed a setting';
      if (r.t === 'keys') { var kn = Object.keys(a).filter(function (x) { return !same(a[x], b[x]); }); if (kn.length > 2) return 'Reset all shortcuts'; if (kn.length === 2 && !a[k]) { k = kn[1]; r = DEFS[k]; } return a[k] ? 'Set the shortcut for ' + r.l + ' to ' + a[k] : 'Removed the shortcut for ' + r.l; }
      if (r.t === 'switch') return 'Turned ' + (a[k] ? 'on' : 'off') + ' ' + r.l;
      if (r.t === 'list') { var x = b[k], y = a[k], nm = function (l, n) { return (l[n] && l[n][r.name]) || 'a ' + r.one; }; if (y.length > x.length) return 'Added a ' + r.one + ' · ' + r.l; if (y.length < x.length) { var n = x.findIndex(function (z, i) { return !same(z, y[i]); }); return 'Removed ' + nm(x, n) + ' · ' + r.l; } return 'Changed ' + nm(y, y.findIndex(function (z, i) { return !same(z, x[i]); })) + ' · ' + r.l; }
      return 'Set ' + r.l + ' to ' + valueText(r, a[k]);
    }
    /* secrets are recorded but never undone, so they stay out of what undo compares and restores */
    function setWithout(o) { var c = clone(o); Object.keys(DEFS).forEach(function (k) { var r = DEFS[k]; if (r.t === 'secret') delete c[k]; else if (r.t === 'list') { var sk = r.f.filter(function (f) { return f.t === 'secret'; }).map(function (f) { return f.k; }); if (sk.length) c[k].forEach(function (it) { sk.forEach(function (x) { delete it[x]; }); }); } }); return c; }
    function putSet(o) { Object.keys(o).forEach(function (k) { var r = DEFS[k], old = SET[k], v = clone(o[k]); if (r && r.t === 'list') r.f.forEach(function (f) { if (f.t === 'secret') v.forEach(function (it) { var was = (S.keptSecrets || {})[k + '/' + it[r.name]]; var m = (old || []).filter(function (x) { return x[r.name] === it[r.name]; })[0]; it[f.k] = m ? m[f.k] : !!was; }); }); SET[k] = v; }); S.setOpen = S.secEdit = S.secDel = null; applyTheme(); }
    /* one dialog in the window holds each of these forms (REQ-COLLECTION-05) */
    var OUTLINE_EDITS = [['New item in it', 'Asks for a title or a Linear ticket, and Task or Plain item'], ['Rename', 'Edits the title'], ['Move to…', 'Searches the outline for the new parent'], ['Delete', 'Lists the items below and the worktrees and sandboxes it removes; Delete is offered once nothing is in the way']];
    function paletteEntries() {
      var cur = byId(S.inspect);
      var ctx = cur ? (runs(cur) ? runnerItems(cur, middle()).map(function (a) { return { kind: 'cmd', name: a.l, target: titleOf(cur), run: a.run }; }).concat([{ kind: 'cmd', name: 'Runner actions…', target: titleOf(cur), run: function () { runnerMenu(cur, middle()); render(); } }]) : []).concat([
        { kind: 'cmd', name: 'Chat with an agent about this', target: titleOf(cur), run: function () { chatAbout(cur.id); } },
        { kind: 'cmd', name: 'New item in this one…', target: titleOf(cur), run: function () { toast(OUTLINE_EDITS[0][1]); } },
        { kind: 'cmd', name: 'Rename this item…', target: titleOf(cur), run: function () { toast(OUTLINE_EDITS[1][1]); } },
        { kind: 'cmd', name: 'Move this item to…', target: titleOf(cur), run: function () { toast(OUTLINE_EDITS[2][1]); } },
        { kind: 'cmd', name: 'Refresh this list', target: titleOf(cur), run: function () { toast('A generated list fetches its items again; it says so in the inspector, with why when it fails'); } },
        { kind: 'cmd', name: 'Delete this item…', target: titleOf(cur), run: function () { toast(OUTLINE_EDITS[3][1]); } },
        { kind: 'cmd', name: 'Add tag…', target: markedCount() ? markedCount() + ' marked items' : titleOf(cur), run: function () { toast('Tag picker with a preview of effects'); } },
        { kind: 'cmd', name: 'Pin tasks', target: markedCount() ? markedCount() + ' marked items' : titleOf(cur), run: function () { toast('Pinned'); } }
      ]) : [];
      var setRows = [].concat.apply([], SETTINGS.filter(function (p) { return p.sections; }).map(function (p) { return [{ kind: 'cmd', ic: 'gear', name: p.title + ' settings', target: 'Settings', run: function () { openSettings(p.id); openPage(p.id); S.sf = 1; } }].concat([].concat.apply([], p.sections.map(function (x) { return x.rows; })).filter(function (r) { return shown(r) && r.l !== p.title; }).map(function (r) { return { kind: 'cmd', ic: 'gear', name: r.l, target: p.title + ' settings', run: function () { showSetting(r.k); } }; })); }));
      var colls = Object.keys(S.configs).map(function (k) { return { kind: 'coll', name: k, target: 'Collection', run: function () { openConfig(k); } }; });
      var items = S.items.map(function (it) { return { kind: 'item', type: it.type, name: titleOf(it), target: it.id, run: function () { goKind('collection'); S.cursor = it.id; select(it.id, S.focus); ensureVisible(it.id); } }; });
      var ui = nextUndo(), ri = nextRedo(), hc = (ui >= 0 ? [{ kind: 'cmd', name: 'Undo', target: S.hist[ui].label, run: function () { undo(); } }] : []).concat(ri >= 0 ? [{ kind: 'cmd', name: 'Redo', target: S.hist[ri].label, run: function () { redo(); } }] : []);
      var cmds = hc.concat(S.surface === 'view' ? layoutCommands().map(function (c) { return { kind: 'cmd', name: c[0], target: slotName(S.focus), run: c[2] }; }) : []).concat([{ kind: 'cmd', name: 'Switch View…', target: S.viewName, run: function () { openPalette('', 'views'); } }], viewCommands().map(function (c) { return { kind: 'cmd', name: c[0], target: S.viewName, run: c[1] }; })).concat([
        { kind: 'cmd', name: 'Needs my decision', target: 'Collection', run: function () { openConfig('Needs my decision'); } },
        { kind: 'cmd', name: 'Resolve blockers', target: openIds(null).length + ' waiting for you', run: function () { goPanel('blockers'); } },
        { kind: 'cmd', name: 'Shepherd', target: 'Stalled tasks', run: function () { goPanel('shepherd'); } },
        { kind: 'cmd', name: S.shep.run === 'on' ? 'Pause the shepherd' : S.shep.run === 'paused' ? 'Resume the shepherd' : 'Start the shepherd', target: 'Stalled tasks', run: function () { shepRun(S.shep.run === 'on' ? 'paused' : 'on'); } },
        { kind: 'cmd', name: 'Edit collection', target: S.configName || '<unsaved>', run: function () { goKind('collection'); S.stripOpen = true; S.stripFocus = true; } },
        { kind: 'cmd', name: 'Save a copy', target: S.configName || '<unsaved>', run: function () { var n = (S.configName || 'Collection') + ' copy'; S.configs[n] = clone(S.chips); S.configName = n; toast('Saved as ' + n); } },
        { kind: 'cmd', name: 'New collection', target: 'Collection panel', run: newCollection },
        { kind: 'cmd', name: 'Activity', target: 'What you did', run: function () { goKind('activity'); } },
        { kind: 'cmd', name: 'Log', target: 'Errors, warnings and more', run: openLog },
        { kind: 'cmd', name: 'Incidents', target: 'Failures that hold tasks', run: function () { goKind('incidents'); } },
        { kind: 'cmd', name: 'Report a problem…', target: 'Saves a file to share', run: function () { reportAct('open'); } },
        { kind: 'cmd', name: 'Show the undo conflict prompt', target: 'Demo', run: function () { showConflict('newer'); } },
        { kind: 'cmd', name: 'Show the undo prompt for a workflow run', target: 'Demo', run: function () { showConflict('external'); } },
        { kind: 'cmd', name: 'Show the first run', target: 'Demo', run: showFirstRun },
        { kind: 'cmd', name: 'Keys that work here', target: 'Help', run: function () { S.help = true; } },
        { kind: 'cmd', name: 'Open lifecycle', target: 'Settings', run: function () { openSettings('flow'); S.sf = 1; } },
        { kind: 'cmd', name: 'Settings', target: '⌘,', run: function () { openSettings(); } },
        { kind: 'cmd', name: 'Theme: Monochrome', target: 'Appearance', run: function () { sPut('theme', 'mono'); } },
        { kind: 'cmd', name: 'Theme: Dark', target: 'Appearance', run: function () { sPut('theme', 'dark'); } },
        { kind: 'cmd', name: 'Theme: Light', target: 'Appearance', run: function () { sPut('theme', 'light'); } },
        { kind: 'cmd', name: 'Reset demo', target: 'Mock data', run: function () { reset(); toast('Demo reset'); } }
      ]);
      shortcutRows().forEach(function (r) { if (r.run && SET[r.k]) cmds.forEach(function (c) { if (c.name === r.run) c.target = SET[r.k]; }); });
      return { ctx: ctx, colls: colls, items: items, cmds: cmds, sets: setRows, cur: cur };
    }
    function viewTaken(q) { return Object.keys(S.views).some(function (v) { return v.toLowerCase() === q.toLowerCase(); }); }
    function takenRow(q, page) { return { kind: 'cmd', ic: 'split', name: 'A view named “' + q + '” already exists', note: 'Choose another name', run: function () { openPalette(q, page); } }; }
    /* short pickers that reuse the palette: choose a panel, a view, an edge to move, or a name */
    var PAGES = {
      panel: { title: 'Set panel', ph: 'Find a collection or panel', heading: function () { return 'Show in this slot · ' + slotName(S.focus); }, rows: function () { return panelChoices().map(function (c) { return { kind: c.kind === 'collection' ? 'coll' : 'cmd', ic: c.icon, name: c.label, note: c.sub, run: function () { setPanel(c.kind, c.config); } }; }); } },
      views: { title: 'Switch view', ph: 'Find a view', heading: function () { return 'Views'; }, rows: function () { return Object.keys(S.views).map(function (v) { return { kind: 'cmd', ic: 'split', name: v, note: v === S.viewName ? 'Showing' : 'View', run: function () { openView(v); } }; }); } },
      resize: { title: 'Resize slot', ph: 'Grow or shrink an edge', heading: function () { return slotName(S.focus); }, rows: function () {
        var out = []; [['Grow', 80], ['Shrink', -80]].forEach(function (g) { [['left', 'left'], ['right', 'right'], ['up', 'top'], ['down', 'bottom']].forEach(function (d) { if (dividerAt(S.tree, S.focus, d[0]) !== null) out.push({ kind: 'cmd', ic: 'split', name: g[0] + ' at the ' + d[1] + ' edge', note: '', run: function () { hint = 'Resized ' + slotName(S.focus); pushEdge(d[0], g[1]); } }); }); }); return out; } },
      newview: { title: 'New view', ph: 'Name the new view', heading: function () { return 'Start from'; }, rows: function (q) {
        var free = function (n) { var k = 2, x = n; while (viewTaken(x)) x = n + ' ' + k++; return x; }; q = q.trim(); if (q && viewTaken(q)) return [takenRow(q, 'newview')];
        return [{ kind: 'cmd', ic: 'split', name: 'Empty', note: 'One empty slot', run: function () { newView(q || free('New view')); } }].concat(Object.keys(S.views).sort(function (a, b) { return (b === S.viewName) - (a === S.viewName); }).map(function (v) { return { kind: 'cmd', ic: 'split', name: 'A copy of ' + v, note: leaves(S.views[v]).length + ' slots', run: function () { newView(q || free(v + ' copy'), v); } }; })); } },
      renameview: { title: 'Rename view', ph: 'New name', heading: function () { return S.viewName; }, rows: function (q) { q = q.trim(); if (!q || q === S.viewName) return []; if (viewTaken(q) && q.toLowerCase() !== S.viewName.toLowerCase()) return [takenRow(q, 'renameview')]; return [{ kind: 'cmd', ic: 'pen', name: 'Rename to “' + q + '”', note: '', run: function () { renameView(q); } }]; } }
    };
    function paletteSections() {
      var p = S.palette;
      if (PAGES[p.page]) {
        var rows = PAGES[p.page].rows(p.q);
        return rows.length ? [{ heading: PAGES[p.page].heading(), rows: /view$/.test(p.page) ? rows : rows.filter(function (r) { var m = fuzzy(p.q, r.name); r.hits = m && m.hits; return !!m; }) }].filter(function (x) { return x.rows.length; }) : [];
      }
      var E = paletteEntries();
      if (p.page === 'actions') {
        var t = p.actionsFor;
        return [{ heading: 'Actions · ' + t.name, rows: ['Open', 'Open beside', 'Chat with an agent about this', 'Add tag…', 'Pin', 'Copy link'].map(function (n) { return { kind: 'cmd', name: n, target: t.name, run: function () { if (n === 'Open' || n === 'Open beside') t.run(); else if (n.indexOf('Chat') === 0 && t.kind === 'item') chatAbout(t.target); else toast(n + ' · ' + t.name); } }; }).filter(function (r) { var m = fuzzy(p.q, r.name); r.hits = m && m.hits; return !!m; }) }];
      }
      var secs = [];
      if (E.cur) secs.push({ heading: E.cur.title, rows: E.ctx });
      secs.push({ heading: S.configName || 'This collection', rows: results().map(function (it) { return E.items.filter(function (x) { return x.target === it.id; })[0]; }) });
      secs.push({ heading: 'Everywhere', rows: E.cmds.concat(E.colls).concat(E.items).concat(S.palette.q.trim() ? E.sets : []) });
      var q = p.q, seen = {};
      secs.forEach(function (s) {
        s.rows = s.rows.map(function (r) { var m = fuzzy(q, r.name); if (!m) return null; var key = r.kind + r.name + r.target; if (seen[key]) return null; seen[key] = 1; return Object.assign({}, r, { hits: m.hits, score: m.score + (S.usage[r.name] || 0) * 0.8 }); }).filter(Boolean);
        if (q) s.rows.sort(function (a, b) { return b.score - a.score; });
        s.rows = s.rows.slice(0, q ? 6 : 4);
        s.best = s.rows.length ? s.rows[0].score : -1;
      });
      secs = secs.filter(function (s) { return s.rows.length; });
      if (q) { var top = secs.slice().sort(function (a, b) { return b.best - a.best; })[0]; if (top && top.best > secs[0].best + 4) { secs.splice(secs.indexOf(top), 1); secs.unshift(top); } }
      return secs;
    }
    function flatPalette() { var out = []; paletteSections().forEach(function (s, si) { s.rows.forEach(function (r) { out.push({ r: r, si: si }); }); }); return out; }
    function renderPalette() {
      var p = S.palette, secs = paletteSections(), k = 0;
      var list = secs.map(function (s) {
        return '<div class="zp-sec z-label">' + esc(s.heading) + '</div>' + s.rows.map(function (r) {
          var i = k++;
          return '<div class="zp-row' + (i === p.i ? ' cur' : '') + '" data-act="palrun" data-arg="' + i + '"><span class="k">' + icon(r.ic || (r.kind === 'item' ? TYPE_ICON[r.type] : r.kind === 'coll' ? 'coll' : 'cmd')) + '</span><span class="n">' + hl(r.name, r.hits) + (r.target && r.kind === 'cmd' ? ' <span class="tgt">· ' + esc(r.target) + '</span>' : '') + '</span>' +
            '<span class="z-ter z-sm">' + (r.note != null ? esc(r.note) : r.kind === 'item' ? '<span class="z-mono">' + esc(r.target) + '</span>' : r.kind === 'coll' ? 'Collection' : 'Command') + '</span></div>';
        }).join('');
      }).join('') || '<div class="z-sec" style="padding:24px;text-align:center">' + (p.page === 'renameview' ? 'Type a new name' : 'No matches') + '</div>';
      return '<div class="zw-backdrop" data-act="palclose"></div><div class="zp"><div class="zp-in">' + icon('search', 'z-ter') + (p.page === 'actions' ? '<span class="zp-crumb">Actions · ' + esc(p.actionsFor.name) + '</span>' : PAGES[p.page] ? '<span class="zp-crumb">' + PAGES[p.page].title + '</span>' : '') +
        '<input id="zw-pal" placeholder="' + (p.page === 'actions' ? 'Filter actions' : PAGES[p.page] ? PAGES[p.page].ph : 'Search tod') + '" value="' + esc(p.q) + '"></div><div class="zp-list">' + list + '</div>' +
        '<div class="zp-foot"><span><span class="z-kbd">↑↓</span> move</span>' + (PAGES[p.page] ? '' : '<span><span class="z-kbd">⌥↑↓</span> section</span>') + '<span><span class="z-kbd">↵</span> open or run</span>' + (PAGES[p.page] ? '' : '<span><span class="z-kbd">⇧↵</span> actions</span>') + '<span><span class="z-kbd">esc</span> back</span></div></div>';
    }
    /* Keys: only what a key press would do right now, where focus is (CON-KEYBOARD context) */
    function keyContext() {
      var g = [], it, dec;
      function sec(t, rows) { rows = rows.filter(Boolean); if (rows.length) g.push([t, rows]); }
      var many = leaves(S.tree).length > 1, fs = kindOf(S.focus) === 'keys' && slotOf(S.prev) ? S.prev : S.focus, K = kindOf(fs);
      var slotKeys = [many ? ['⌘⌥ arrows', 'Focus the slot that way'] : null, many ? ['⌘⌥⇧ arrows', 'Push this slot’s edge that way'] : null, ['⌘P', 'Choose this slot’s panel'], FOLLOWS[K] ? ['⌘⌥P', 'Choose what it follows'] : null, ['⌘⌥L', 'Layout menu: split, span, resize, remove']];
      var un = nextUndo(), re = nextRedo();
      var anywhere = [['⌘K', 'Search tod'], un >= 0 ? ['⌘Z', 'Undo: ' + S.hist[un].label] : null, re >= 0 ? ['⌘⇧Z', 'Redo: ' + S.hist[re].label] : null, ['⌘⌥V', 'Switch, create, rename views'], S.surface === 'settings' ? ['⌘⌥ arrows', 'Focus the column to the left or right'] : null, ['⌘,', S.surface === 'settings' ? 'Close settings' : 'Settings'], ['F1', 'Show keys here'], ['⇧F1', hasKeys() ? 'Close the Keys slot' : 'Dock the keys in a slot']];
      if (S.palette) {
        var pal = S.palette.page === 'actions', pg = PAGES[S.palette.page];
        if (pg) { sec(pg.title, [['type', pg.ph], S.palette.page === 'renameview' ? null : ['↑ ↓', 'Move'], ['↵', S.palette.page === 'renameview' ? 'Rename' : 'Choose'], ['Esc', 'Close, focus returns']]); return { title: pg.title, groups: g }; }
        sec(pal ? 'Palette · actions' : 'Palette', [['type', pal ? 'Filter actions' : 'Search; abbreviations work (p rn)'], ['↑ ↓', 'Move'], pal ? null : ['⌥↑ / ⌥↓', 'Previous or next section'], ['↵', pal ? 'Run the action' : 'Open or run'], pal ? null : ['⇧↵', 'Actions for the result'], ['Esc', pal ? 'Back to results' : 'Close, focus returns']]);
        return { title: pal ? 'Palette actions' : 'Palette', groups: g };
      }
      if (S.menu) { sec('Menu', [['↑ ↓', 'Move'], ['↵', 'Choose'], ['Esc', 'Close']]); return { title: 'Menu', groups: g }; }
      var id = document.activeElement && document.activeElement.id;
      if (id === 'zw-chip-in') {
        sec('Editing a chip', [['type', 'Criterion, e.g. "status is Review"'], suggestions().length > 1 ? ['↑ ↓', 'Choose a suggestion'] : null, ['↵', 'Apply'], /^show /i.test(S.chipEdit.text) ? [',', 'Complete the field and add another'] : null, ['Esc', 'Cancel']]);
        return { title: 'Chip editor', groups: g };
      }
      if (id === 'zw-chat-in') { sec('Writing a message', [['⌘↵', 'Send'], ['Esc', 'Leave the box (draft kept)']]); sec('Anywhere', anywhere.slice(0, 1)); return { title: 'Conversation · composing', groups: g }; }
      if (id === 'zw-blk-in') { sec('Writing an answer', [['↵', 'Send it'], ['Esc', 'Leave the box (text kept)']]); return { title: 'Resolve blockers · writing', groups: g }; }
      if (id === 'zw-set-q') { sec('Find a setting', [['type', 'Part of its name, or what it does'], ['↓', 'Go to the matches'], ['Esc', S.setQ ? 'Clear' : 'Leave']]); return { title: 'Find a setting', groups: g }; }
      if (id && id.indexOf('zw-st-') === 0) { sec('Text field', [['↵', 'Save'], ['Esc', 'Put back the saved value'], ['⌘Z', 'Undo typing']]); return { title: 'Text field', groups: g }; }
      if (id && id.indexOf('zw-int-') === 0) { sec('Number field', [['0–9', 'Type the value'], ['↑ ↓', 'Step 1'], ['⇧↑ / ⇧↓', 'Step 10'], ['↵', 'Save'], ['Esc', 'Put back the saved value']]); return { title: 'Number field', groups: g }; }
      if (S.surface === 'settings') {
        var st = settingsHelp(sec);
        sec('Anywhere', [['Esc', 'Close settings']].concat(anywhere)); return { title: 'Settings · ' + st, groups: g };
      }
      if (fs === 'float') anywhere = [['Esc', 'Close the floating panel']].concat(anywhere);
      if (K === 'empty') { sec('Empty slot', [['↵', 'Choose a panel']]); sec('Slots', slotKeys); sec('Anywhere', anywhere); return { title: 'Empty slot', groups: g }; }
      if (K === 'log') { sec('Log', [['↑ ↓', 'Move'], ['⇧↑ ⇧↓', 'Mark a range'], ['⌘C', 'Copy what is marked'], ['/', 'Search'], ['L  S', 'Next level, next source']]); sec('Slots', slotKeys); sec('Anywhere', anywhere); return { title: 'Log', groups: g }; }
      if (K === 'activity') { var ah = S.hist.filter(function (h) { return h.id === S.histId; })[0]; sec('Activity', [ah ? ['↑ ↓', 'Move'] : null, ah && !ah.out ? ['↵', S.hist.indexOf(ah) >= S.pos ? 'Redo to here' : 'Undo to here'] : null]); sec('Slots', slotKeys); sec('Anywhere', anywhere); return { title: 'Activity', groups: g }; }
      if (K === 'shepherd' || K === 'blockers') { opsHelp(K, slotOf(fs), sec); sec('Slots', slotKeys); sec('Anywhere', anywhere); return { title: KIND[K][1], groups: g }; }
      if (K === 'keys') { sec('Slots', slotKeys); sec('Anywhere', anywhere); return { title: 'Keys', groups: g }; }
      if (K === 'collection' && S.stripOpen && S.stripFocus) {
        sec('Chips', [S.chips.length > 1 ? ['← →', 'Previous or next chip'] : null, S.chips.length > 1 ? ['Home / End', 'First or last chip'] : null, S.chips.length ? ['↵', 'Edit the chip'] : null, ['Space', 'Add a criterion'], S.chips.length ? ['⌫', 'Remove the chip'] : null, ['↓', 'Back to the rows'], ['Esc', 'Close the chips']]);
        sec('Slots', slotKeys); sec('Anywhere', anywhere); return { title: 'Collection · chips', groups: g };
      }
      if (K === 'collection') {
        var row = visibleRows().filter(function (r) { return r.id === S.cursor; })[0], grp = row && row.kind === 'group', nest = S.chips.some(function (c) { return c.kind === 'nest'; });
        sec('Rows', [['↑ ↓', 'Move the cursor'], visibleRows().some(function (r) { return r.kind === 'group'; }) ? ['⌥↑ / ⌥↓', 'Previous or next group'] : null, grp ? null : ['Space', S.marks[S.cursor] ? 'Unmark the row' : 'Mark the row'], ['⇧↑ / ⇧↓', 'Mark a range'],
          grp ? ['← →', 'Collapse or expand the group'] : nest ? ['← →', 'Collapse or expand the branch'] : (row && row.group ? ['←', 'Go to the group'] : null),
          grp ? ['↵', 'Collapse or expand'] : ['↵', 'Open in the inspector'], ['⇧↵', 'Actions' + (markedCount() ? ' for ' + markedCount() + ' marked' : ' for this row')], grp ? null : ['N / ⇧N', 'New item after it, or in it'], grp ? null : ['F2', 'Rename'], grp ? null : ['M', 'Move to…'], grp ? null : ['⌥← / ⌥→', 'Move out, or into the item above'], grp ? null : ['⌘⌫', 'Delete, showing what it removes'], markedCount() ? ['Esc', 'Clear marks'] : null,
          S.stripOpen && visibleRows()[0] && visibleRows()[0].id === S.cursor ? ['↑', 'Up to the chips'] : null, S.stripOpen ? null : ['/', 'Edit the collection (chips)']]);
        sec('Slots', slotKeys); sec('Anywhere', anywhere); return { title: 'Collection · rows', groups: g };
      }
      it = byId(K === 'inspector' ? shownIn(slotOf(fs)) : S.chatTarget); dec = it && it.decision && !it.decision.answer ? it.decision : null;
      if (dec && dec.kind === 'draft') sec(KIND[K][1], [['1', 'Look it over in Resolve blockers']]);
      else if (K === 'inspector') sec('Inspector', [dec ? ['1–' + dec.options.length, 'Answer: ' + dec.options.join(' / ')] : null, ['D', 'Edit the description'], ['F2', 'Rename'], ['M', 'Move to…'], ['⌘⌫', 'Delete, showing what it removes']]);
      else sec('Conversation', [dec ? ['1–' + dec.options.length, 'Answer: ' + dec.options.join(' / ')] : null, ['click the box', 'Write a message']]);
      sec('Slots', slotKeys); sec('Anywhere', anywhere);
      return { title: K === 'inspector' ? 'Inspector' : 'Conversation', groups: g };
    }
    function keyRows(c) {
      return c.groups.map(function (gr) { return '<div class="zk-sec">' + esc(gr[0]) + '</div>' + gr[1].map(function (r) { return '<div class="zk-row"><span class="zk-k">' + (/^[a-z ]+$/.test(r[0]) ? '<span class="z-ter">' + esc(r[0]) + '</span>' : '<span class="z-kbd">' + esc(r[0]) + '</span>') + '</span><span class="z-sec">' + esc(r[1]) + '</span></div>'; }).join(''); }).join('');
    }
    function renderHelp() {
      var c = keyContext();
      return '<div class="zw-peek-keys zk"><div class="zk-head"><span class="t">Keys</span><span class="z-ter">' + esc(c.title) + '</span><span class="sp"></span>' + Button({ icon: 'dock', variant: 'ghost', size: 'sm icon', act: 'helpdock', title: 'Dock in a slot (⇧F1)' }) + Button({ icon: 'x', variant: 'ghost', size: 'sm icon', act: 'helpclose', title: 'Close (F1 or Esc)' }) + '</div>' + keyRows(c) + '</div>';
    }
    function renderKeysSlot(s) {
      var c = keyContext();
      return (s ? slotOpen(s, 'zw-keys') : '<div class="zw-slot zw-keys fixed">') + '<div class="zw-slot-head">' + slotTitle('keys', c.title) + '<span class="sp"></span>' + Button({ icon: 'float', variant: 'ghost', size: 'sm icon', act: 'helpfloat', title: 'Show as a popup (F1)' }) + Button({ icon: 'x', variant: 'ghost', size: 'sm icon', act: 'helpundock', title: 'Close the slot (⇧F1)' }) + '</div><div class="zw-slot-body zk-body">' + keyRows(c) + '</div></div>';
    }
    function renderMenu() {
      if (!S.menu) return '';
      var m = S.menu, inner = '';
      if (m.kind === 'scope') {
        var cur = byId(S.cursor), mc = markedCount(), row = visibleRows().filter(function (r) { return r.id === S.cursor; })[0];
        var scopes = [['Focused item', cur ? titleOf(cur) : '', 1]];
        if (mc) scopes.push(['Marked items', mc + ' items', mc]);
        if (row && row.group) scopes.push(['This group', row.group, visibleRows().filter(function (r) { return r.group === row.group && r.kind === 'item'; }).length]);
        scopes.push(['All matches', results().length + ' items', results().length]);
        inner = '<div class="hd z-label">Act on</div>' + scopes.map(function (s, i) { return '<div class="it' + (i === m.i ? ' cur' : '') + '" data-act="scope" data-arg="' + i + '"><span>' + esc(s[0]) + '</span><span class="sp"></span><span class="z-ter z-sm">' + esc(s[1]) + '</span></div>'; }).join('') +
          '<div class="z-sep"></div>' + ['Add tag…', 'Chat with an agent about this', 'All actions…'].map(function (a) { return '<div class="it" data-act="toast" data-arg="' + a + '">' + a + '</div>'; }).join('');
      }
      if (m.kind === 'panel') inner = ['New collection', 'Open collection', 'Save a copy', 'Rename collection', 'Delete collection', 'Create from selection'].map(function (a) { return '<div class="it" data-act="panelcmd" data-arg="' + a + '">' + a + '</div>'; }).join('');
      if (m.kind === 'layout') inner = '<div class="hd z-label">' + esc(slotName(S.focus)) + '</div>' + layoutCommands().map(function (c, i) { return '<div class="it' + (i === m.i ? ' cur' : '') + '" data-act="layoutcmd" data-arg="' + i + '"><span>' + c[0] + '</span><span class="sp"></span><span class="z-ter z-sm">' + c[1] + '</span></div>'; }).join('');
      if (m.kind === 'views') { var vs = Object.keys(S.views); inner = '<div class="hd z-label">Views</div>' + vs.map(function (v, i) { return '<div class="it' + (i === m.i ? ' cur' : '') + '" data-act="view" data-arg="' + esc(v) + '"><span class="ck">' + (v === S.viewName ? icon('check') : '') + '</span><span>' + esc(v) + '</span><span class="sp"></span>' + '</div>'; }).join('') + '<div class="z-sep"></div>' + viewCommands().map(function (c, i) { return '<div class="it' + (i + vs.length === m.i ? ' cur' : '') + '" data-act="viewcmd" data-arg="' + i + '"><span class="ck"></span><span>' + c[0] + '</span></div>'; }).join(''); }
      if (m.kind === 'pick') inner = (m.title ? '<div class="hd z-label">' + esc(m.title) + '</div>' : '') + m.items.map(function (o, i) { return (o.sep ? '<div class="z-sep"></div>' : '') + '<div class="it' + (i === m.i ? ' cur' : '') + '" data-act="op-menu" data-arg="' + i + '"' + (o.slot ? ' data-src="' + o.slot + '"' : '') + '><span class="ck">' + (o.on ? icon('check') : '') + '</span>' + (o.icon ? icon(o.icon, 'z-ter') : '') + '<span>' + esc(o.l) + '</span>' + (o.sub ? '<span class="sp"></span><span class="z-ter z-sm">' + esc(o.sub) + '</span>' : '') + '</div>'; }).join('');
      if (m.kind === 'opts') inner = setOpts(m.path).map(function (o, i) { var v = Array.isArray(o) ? o[0] : o; return '<div class="it' + (i === m.i ? ' cur' : '') + '" data-act="spick" data-arg="' + esc(m.path + '|' + v) + '"><span class="ck">' + (v === setOptNow(m.path) ? icon('check') : '') + '</span><span>' + esc(Array.isArray(o) ? o[1] : o) + '</span></div>'; }).join('');
      return '<div class="z-menu' + (m.kind === 'opts' ? ' opts' : '') + '" style="left:' + m.x + 'px;top:' + m.y + 'px">' + inner + '</div>';
    }
    /* a status-bar count: a link that peeks what it counted; bold while a slot shows it */
    function statusCount(kind, config, what, label, style) {
      var docked = dockedTrigger(kind, config), arg = kind + (config ? '|' + config : '');
      return '<span class="z-link' + (docked ? ' docked' : '') + '" data-act="peek" data-arg="' + esc(arg) + '" title="' + (docked ? 'Go to ' : kind === 'log' ? 'Open ' : 'Peek at ') + esc(what) + '"' + (style ? ' style="' + style + '"' : '') + '>' + esc(label) + '</span>';
    }
    function render() {
      fixFollows(); track();
      var ae = document.activeElement, keep = ae && (ae.id === 'zw-chat-in' || ae.id === 'zw-chip-in' || ae.id === 'zw-pal' || ae.id === 'zw-set-q' || ae.id === 'zw-blk-in' || ae.id === 'zw-log-q' || /^zw-(st|int)-/.test(ae.id)) ? { id: ae.id, s: ae.selectionStart, e: ae.selectionEnd, v: ae.value } : null, oldPage = el.querySelector('.zs-page'), top = oldPage && S.setTop !== 0 ? oldPage.scrollTop : 0, oldNav = el.querySelector('.zs-navs'), navTop = oldNav ? oldNav.scrollTop : 0; S.setTop = null;
      var SC = '.zw-slot-body, .zc-log, .zb-main', skey = function (n) { var q = n.closest('[data-slot]'); return (q ? q.getAttribute('data-slot') : '') + '|' + n.className + '|' + (n.getAttribute('data-sk') || ''); }, tops = {}, still = quiet; quiet = false; el.querySelectorAll(SC).forEach(function (n) { if (n.scrollTop) tops[skey(n)] = n.scrollTop; });
      var body = '<div class="zw-body">' + (S.surface === 'settings' ? renderSettings() : renderNode(S.tree, '')) + '</div>' +
        (S.float && S.surface === 'view' ? '<div class="zw-float' + (S.float.at ? ' at-' + S.float.at : '') + '">' + renderSlot(S.float) + '<span class="zw-float-acts">' + Button({ icon: 'dock', variant: 'ghost', size: 'sm icon', act: 'floatdock', title: 'Dock in a slot' }) + Button({ icon: 'x', variant: 'ghost', size: 'sm icon', act: 'floatclose', title: 'Close (Esc)' }) + '</span></div>' : '') + renderLogWin();
      bindActive();
      var need = S.items.filter(function (i) { return i.decision && !i.decision.answer; }).length;
      el.innerHTML = renderBar() + body +
        '<div class="zw-status">' + statusCount('blockers', '', 'Resolve blockers', (need === 1 ? '1 task needs you' : need + ' tasks need you'), 'color:var(--status-input)') + statusCount('shepherd', '', 'the shepherd', (S.shep.run === 'on' ? heldIds().length + ' being shepherded' : S.shep.run === 'paused' ? 'Shepherd paused' : 'Shepherd off')) + statusCount('collection', 'Agents working', 'the agents working', S.items.filter(function (i) { return i.status === 'Working'; }).length + ' agents working') + (incidentsOpen().length ? statusCount('incidents', '', 'the incidents', incidentsOpen().length + (incidentsOpen().length === 1 ? ' incident' : ' incidents')) : '') + '<span style="flex:1"></span><span>Mock data · ZGX look (Zeron)</span>' + statusCount('log', '', 'the log', logLabel(), S.log.seen ? 'color:var(--text-tertiary)' : 'color:var(--danger)') + '</div>' +
        (S.palette ? renderPalette() : '') + (S.help ? renderHelp() : '') + (S.conflict ? renderConflict() : '') + (S.first ? renderFirstRun() : '') + (S.report ? renderReport() : '') + renderMenu() +
        '<div class="zw-toasts">' + S.toasts.map(function (t) { return '<div class="zw-toast">' + esc(t.t) + '</div>'; }).join('') + '</div>';
      if (S.first) el.querySelector('#zw-first-in').focus();
      if (S.palette) { var pi = el.querySelector('#zw-pal'); pi.focus(); pi.setSelectionRange(pi.value.length, pi.value.length); }
      else if (S.chipEdit) { var ci = el.querySelector('#zw-chip-in'); if (ci) { ci.focus(); if (keep && keep.id === 'zw-chip-in') ci.setSelectionRange(keep.s, keep.e); else ci.setSelectionRange(ci.value.length, ci.value.length); } }
      else if (keep && keep.id === 'zw-chat-in') { var ta = kindOf(S.focus) === 'conversation' && slotEl(S.focus) && slotEl(S.focus).querySelector('#zw-chat-in'); if (ta) { ta.focus(); ta.setSelectionRange(keep.s, keep.e); } }
      else if (focusBlk || (keep && keep.id === 'zw-blk-in')) { var bi = slotEl(S.focus) && slotEl(S.focus).querySelector('#zw-blk-in'); if (bi && (focusBlk || document.contains(bi))) { bi.focus({ preventScroll: true }); if (!focusBlk) bi.setSelectionRange(keep.s, keep.e); else bi.setSelectionRange(bi.value.length, bi.value.length); } focusBlk = false; }
      el.querySelectorAll(SC).forEach(function (n) { var t0 = tops[skey(n)]; if (t0) n.scrollTop = t0; });
      if (!still) el.querySelectorAll('.zw-slot-body').forEach(function (b) { var cur = b.querySelector('.z-row.cur, .z-group.cur, .zo-row.cur'); if (cur && cur.scrollIntoViewIfNeeded) cur.scrollIntoViewIfNeeded(false); });
      bindGraphViews(el, GV, null, S.surface === 'settings' ? lcLink : null); if (S.surface === 'settings') { bindSettings(); afterSettings(keep, top, navTop); bindLcEdit(); }
      bindIntegerFields(el, function (key, n) { sPut(key, n); later(); }, function () { el.focus(); });
      keyHints();
      el.querySelectorAll('[title]').forEach(function (n) { n.setAttribute('data-tip', n.getAttribute('title')); n.removeAttribute('title'); });
      tipEl = null;
    }
    /* hover information after SET.hoverDelay (Settings › Appearance) */
    var tipEl = null, tipTimer = null, tipFor = null;
    function hideTip() { clearTimeout(tipTimer); tipTimer = null; tipFor = null; if (tipEl) { tipEl.remove(); tipEl = null; } }
    el.addEventListener('mouseover', function (e) {
      var t = e.target.closest && e.target.closest('[data-tip]');
      if (t === tipFor) return;
      hideTip(); if (!t) return; tipFor = t;
      tipTimer = setTimeout(function () {
        if (!el.contains(t)) return;
        var r = t.getBoundingClientRect(), b = el.getBoundingClientRect();
        tipEl = document.createElement('div'); tipEl.className = 'z-tip'; tipEl.textContent = t.getAttribute('data-tip'); el.appendChild(tipEl);
        var x = r.left - b.left + r.width / 2 - tipEl.offsetWidth / 2, y = r.bottom - b.top + 6;
        if (y + tipEl.offsetHeight > b.height - 4) y = r.top - b.top - tipEl.offsetHeight - 6;
        tipEl.style.left = Math.max(4, Math.min(b.width - tipEl.offsetWidth - 4, x)) + 'px'; tipEl.style.top = y + 'px';
      }, SET.hoverDelay);
    });
    el.addEventListener('mouseleave', hideTip);
    el.addEventListener('mousedown', hideTip, true);
    el.addEventListener('keydown', hideTip, true);

    /* ---------- actions ---------- */
    function openConfig(name) { goKind('collection'); S.configName = name; S.chips = clone(S.configs[name]); S.chipEdit = null; S.marks = {}; var r = visibleRows().filter(function (x) { return x.kind === 'item'; })[0]; if (r) S.cursor = r.id; }
    function ensureVisible(id) { var it = byId(id); if (!visibleRows().some(function (r) { return r.id === id; })) { S.configName = null; S.chips = [{ kind: 'filter', f: 'Text', op: 'contains', v: titleOf(it) }]; } }
    function chatAbout(id) { goKind('conversation'); S.chatTarget = id; var cp = slotOf(S.focus).panel; if (cp.follow && cp.follow.item && cp.follow.item !== id) { cp.follow = { item: id }; hint = 'Pinned Conversation to ' + titleOf(byId(id)); } setTimeout(function () { var t = slotEl(S.focus) && slotEl(S.focus).querySelector('#zw-chat-in'); if (t) t.focus(); }, 0); }
    function answer(id, k) {
      var it = byId(id); if (!it || !it.decision || it.decision.answer) return;
      if (it.decision.kind === 'credential' && k !== 1) { showBrief(id); blkOption(id, k, slotOf(S.focus)); return; }
      it.decision.answer = it.decision.options[k]; it.decision.when = 'now';
      if (it.status === 'Needs decision' || it.status === 'Approval' || it.status === 'Failed') it.status = 'Working';
      toast('Answered · ' + it.decision.answer + ' · shown in the inspector and the conversation');
    }
    function toggleTheme() { var d = (document.documentElement.getAttribute('data-theme') || 'dark') === 'dark'; document.documentElement.setAttribute('data-theme', d ? 'light' : 'dark'); }
    function send() {
      var id = S.chatTarget, text = (S.draft[id] || '').trim(); if (!text) return;
      note('Sent a message about ' + (byId(id) ? titleOf(byId(id)) : 'this')); S.draft[id] = ''; (S.chats[id] = S.chats[id] || []).push({ who: 'user', text: text }, { who: 'working' }); render();
      setTimeout(function () {
        var it = byId(id), log = { push: function (r) { finishTurn(id, r); } };
        if (/tag|keyboard/i.test(text)) log.push({ who: 'agent', text: 'This touches keyboard behaviour, so I suggest the tag rather than applying it: it would add CON-KEYBOARD-01 to the item.', changes: [{ kind: 'suggested', text: 'Add tag Keyboard-first to ' + (it ? titleOf(it) : 'this item') }] });
        else if (/\?\s*$/.test(text)) log.push({ who: 'agent', text: 'Short answer: the run record keeps both numbers; the query shows whichever the open decision picks.' });
        else log.push({ who: 'agent', text: '', changes: [{ kind: 'recorded', text: 'Updated description of ' + (it ? titleOf(it) : 'the item') }] });
      }, 4000);
    }
    function chipApply(text) {
      var c = parseChip(text);
      if (!c) { toast('Not a criterion yet: try "Tag is Design" or "Group by Phase"'); return false; }
      var idx = S.chipEdit.idx;
      if (c.kind !== 'filter') {
        var ex = S.chips.findIndex(function (x, i) { return x.kind === c.kind && i !== idx; });
        if (ex >= 0) { S.chips[ex] = c; if (idx < S.chips.length) S.chips.splice(idx, 1); }
        else if (idx < S.chips.length) S.chips[idx] = c; else S.chips.push(c);
      } else if (idx < S.chips.length) S.chips[idx] = c; else { var firstArr = S.chips.findIndex(function (x) { return x.kind !== 'filter'; }); S.chips.splice(firstArr < 0 ? S.chips.length : firstArr, 0, c); }
      var order = { filter: 0, show: 1, sort: 2, group: 3, nest: 4 };
      S.chips.sort(function (a, b) { return order[a.kind] - order[b.kind]; });
      S.chipSel = S.chips.indexOf(c); S.chipEdit = null; saveConfig(); return true;
    }
    function moveCursor(d, extend) {
      var rows = visibleRows(), i = rows.findIndex(function (r) { return r.id === S.cursor; });
      var j = i;
      do { j += d; } while (extend && rows[j] && rows[j].kind === 'group');
      if (!rows[j]) return;
      if (extend) {
        if (!S.anchor) S.anchor = S.cursor;
        S.cursor = rows[j].id;
        var a = rows.findIndex(function (r) { return r.id === S.anchor; }), b = j, lo = Math.min(a, b), hi = Math.max(a, b);
        rows.forEach(function (r, k) { if (r.kind === 'item' && k >= lo && k <= hi) S.marks[r.id] = true; });
      } else { S.anchor = null; S.cursor = rows[j].id; }
    }
    function act(a, t, e) {
      var arg = t.getAttribute('data-arg');
      if (a.indexOf('op-') === 0) { if (!opsAct(a.slice(3), arg, t)) render(); return; }
      switch (a) {
        case 'settings': if (S.surface === 'settings') closeSettings(); else openSettings(); break;
        case 'page': openPage(arg); S.sf = 0; break;
        case 'sfocus': S.sf = +arg; break;
        case 'viewmenu': case 'layoutmenu': openBarMenu(a === 'viewmenu' ? 'views' : 'layout'); return;
        case 'hist': S.histId = +arg; break;
        case 'logrow': S.log.cur = +arg; break;
        case 'logset': var lv = arg.split('|'); S.log[lv[0]] = lv[1]; break;
        case 'histgo': goTo(+arg); break;
        case 'view': S.menu = null; openView(arg); break;
        case 'viewcmd': S.menu = null; viewCommands()[+arg][1](); break;
        case 'layoutcmd': S.menu = null; layoutCommands()[+arg][2](); break;
        case 'slotpanel': openPalette('', 'panel'); return;
        case 'slotremove': removeSlot(arg); break;
        case 'floatclose': closeFloat(); break;
        case 'floatdock': dockFloat(); break;
        case 'logclose': closeLog(); break;
        case 'peek': if (arg === 'log') { openLog(); break; } var pk = arg.split('|'); peek(pk[0], arg, pk[1]); break;
        case 'follow': render(); followMenu(arg); return;
        case 'navto': render(); navigateMenu(arg); return;
        case 'palette': openPalette(); return;
        case 'krec': case 'ktake': case 'kcancel': settingsAct(a, arg); break;
        case 'setsel': pickStop(arg); break;
        case 'stog': case 'sseg': case 'smulti': case 'sopen': case 'spick': case 'sreset': case 'sdo': case 'secedit': case 'secdel': case 'seccancel': case 'secgone': case 'vmgone': case 'sadd': case 'sdel': case 'smove': case 'sunuse': case 'suse': settingsAct(a, arg); break;
        case 'workcur': S.workCur = arg; break;
        case 'impl': case 'impltake': case 'implcur': var isl = t.closest('[data-slot]'); implAct(a, arg, isl && isl.getAttribute('data-slot')); break;
        case 'cflchoose': cflChoose(+arg); return;
        case 'runner': runnerAct(t, arg); render(); return;
        case 'incdismiss': S.incGone[arg] = true; break;
        case 'inctask': S.inspect = arg; openFloat('inspector'); S.float.panel.follow = { item: arg }; break;
        case 'report': reportAct(arg); return;
        case 'firstpick': S.first.path = '/Users/ana/tod-data'; S.first.said = ''; break;
        case 'firstgo': firstGo(); return;
        case 'firstquit': S.first = null; el.focus(); toast('tod closed; nothing was written'); render(); return;
        case 'cflcancel': S.conflict = null; el.focus(); toast('Nothing changed'); return;
        case 'help': S.help = !S.help; break;
        case 'helpclose': S.help = false; break;
        case 'helpdock': case 'helpundock': toggleKeys(); break;
        case 'helpfloat': toggleKeys(); S.help = true; break;
        case 'focus': break;
        case 'row':
          S.stripOpen = S.stripOpen && !!S.chipEdit;
          if (e.shiftKey && arg.indexOf('g:') !== 0) { S.marks[arg] = !S.marks[arg]; }
          else if (arg.indexOf('g:') === 0 && S.cursor === arg) S.collapsed[arg] = !S.collapsed[arg];
          else { S.cursor = arg; if (arg.indexOf('g:') !== 0) select(arg, S.focus); }
          break;
        case 'inspect': var ls = t.closest('[data-slot]'); openLink(arg, ls ? ls.getAttribute('data-slot') : null); break;
        case 'strip': S.stripOpen = !S.stripOpen; S.stripFocus = S.stripOpen; S.chipSel = 0; S.chipEdit = null; break;
        case 'chip': S.chipSel = +arg; S.chipEdit = { idx: +arg, text: chipText(S.chips[+arg]) }; S.sugI = 0; break;
        case 'chipnew': S.chipEdit = { idx: S.chips.length, text: '' }; S.sugI = 0; break;
        case 'chipcancel': S.chipEdit = null; break;
        case 'suggest': S.chipEdit.text = arg; chipApply(arg); break;
        case 'answer': var parts = arg.split('|'); answer(parts[0], +parts[1]); break;
        case 'discuss': chatAbout(arg); break;
        case 'design': S.design = arg || null; break;
        case 'setup': S.setupOpen = !S.setupOpen; break;
        case 'pull': pullAct(t, arg); render(); return;
        case 'takeup': S.suggested = S.suggested || {}; S.suggested[arg.split(':')[1]] = arg.split(':')[0]; break;
        case 'chatabout': chatAbout(arg); break;
        case 'sessions': S.sessionsOpen = !S.sessionsOpen; break;
        case 'changes': S.changesOpen = !S.changesOpen; break;
        case 'reverse': (S.chats[S.chatTarget] || []).reduce(function (all, m) { return all.concat((m.changes || []).filter(function (c) { return c.kind === 'recorded'; })); }, []).forEach(function (c, i) { if (arg === 'all') c.reversed = true; else if (String(i) === arg) c.reversed = !c.reversed; }); break;
        case 'newchat': S.chats[S.chatTarget] = []; toast('New chat · appears in Sessions after its first message'); break;
        case 'model': S.model = (S.model + 1) % MODELS.length; break;
        case 'send': send(); return;
        case 'acceptsug': case 'dismisssug': var p2 = arg.split('|'), m = S.chats[S.chatTarget][+p2[0]], c = m.changes[+p2[1]]; c.done = a === 'acceptsug' ? 'Accepted' : 'Dismissed';
          if (a === 'acceptsug') { var it = byId(S.chatTarget); if (it && it.tags.indexOf('Keyboard-first') < 0) it.tags.push('Keyboard-first'); toast('Tag applied · CON-KEYBOARD-01 now applies'); } break;
        case 'panelmenu': case 'scopemenu': var r = t.getBoundingClientRect(), b = el.getBoundingClientRect(); S.menu = { kind: a === 'panelmenu' ? 'panel' : 'scope', x: r.left - b.left - 160, y: r.bottom - b.top + 4, i: 0 }; render(); return;
        case 'panelcmd': S.menu = null; if (arg === 'New collection') newCollection(); else if (arg === 'Save a copy') { var nm = (S.configName || 'Collection') + ' copy'; S.configs[nm] = clone(S.chips); S.configName = nm; toast('Saved as ' + nm); } else if (arg === 'Open collection') openPalette('coll'); else toast(arg); break;
        case 'scope': S.menu.i = +arg; toast('Scope: ' + t.textContent); S.menu = null; break;
        case 'toast': S.menu = null; toast(arg); return;
        case 'cmdrun': openConfig(arg); break;
        case 'palclose': S.palette = null; break;
        case 'palrun': S.palette.i = +arg; runPalette(false); return;
        case 'lcsel': if (S.lcMode && S.lcMode.type === 'connect' && !lcIsEdge(arg)) { lcConnectTo(arg); S.sf = 1; return; } if (S.lcMode && S.lcMode.type !== 'connect') { lcCommit(); if (S.lcMode) { S.sf = 1; break; } } S.lcSel = arg; S.sf = 1; break;
        case 'lctool': S.sf = 1; ({ add: lcAdd, insert: lcInsert, connect: function () { lcStart('connect'); }, rename: function () { lcStart('rename'); }, cond: function () { lcStart('cond'); }, del: lcDelete, other: function () { lcOther(+S.lcSel.slice(1)); }, end: lcEndToggle, entry: lcEntry }[arg])(); return;
        case 'lcconnect': S.sf = 1; lcStart('connect'); return;
        case 'lcpub': lcPublish(); return;
        case 'lcdiscard': lcDiscard(); return;
        case 'flownew': S.page = 'flow'; addDraft('Untitled workflow', lcGraph([['start', 'First step', 'operator', 0, 0]], [])); break;
        case 'flowdup': addDraft(curFlow().name + ' copy', clone(lcG())); toast('Draft created'); break;
      }
      render();
    }
    function openBarMenu(kind) {
      var t = el.querySelector('[data-act="' + (kind === 'views' ? 'viewmenu' : 'layoutmenu') + '"]'), r = t.getBoundingClientRect(), b = el.getBoundingClientRect();
      S.menu = { kind: kind, x: r.left - b.left, y: r.bottom - b.top + 4, i: kind === 'views' ? Object.keys(S.views).indexOf(S.viewName) : 0 }; render(); el.focus();
    }
    function openPalette(q, page) { S.palette = { q: q || '', i: 0, page: page || 'search', back: null }; render(); }
    function openSettings(p) { if (p) S.page = p; S.setQ = ''; S.setTop = 0; S.surface = 'settings'; S.sf = 0; S.chipEdit = null; }
    function closeSettings() { S.surface = 'view'; focusView(); }
    function newCollection() { goKind('collection'); S.configName = null; S.chips = []; S.stripOpen = true; S.chipEdit = { idx: 0, text: '' }; }
    function runPalette(actions) {
      var f = flatPalette(), x = f[S.palette.i]; if (!x) return;
      if (actions && PAGES[S.palette.page]) return;
      if (actions) { if (S.palette.page !== 'actions') { S.palette.back = { q: S.palette.q, i: S.palette.i }; S.palette = { page: 'actions', q: '', i: 0, actionsFor: x.r, back: S.palette.back }; } render(); return; }
      S.usage[x.r.name] = (S.usage[x.r.name] || 0) + 1;
      S.palette = null; x.r.run(); render(); el.focus();
    }

    el.addEventListener('click', function (e) {
      if (e.target.closest && e.target.closest('[data-lcedit]')) return;
      if (S.report && !e.target.closest('[data-act="report"]')) return; /* typing and ticking in the report keep what is in it */
      if (S.menu && !e.target.closest('.z-menu')) { S.menu = null; render(); return; } /* a press elsewhere only closes the menu */
      var t = e.target.closest('[data-act]'), sl = e.target.closest('[data-slot]');
      if (S.help && !e.target.closest('.zw-peek-keys') && !(t && /^help/.test(t.getAttribute('data-act')))) S.help = false;
      if (sl && S.surface === 'view') setFocus(sl.getAttribute('data-slot'));
      if (!t) { render(); return; }
      var a = t.getAttribute('data-act');
      if (a === 'focus' && e.target !== t && e.target.closest('textarea,input')) { render(); return; }
      e.stopPropagation(); act(a, t, e);
      if (!document.activeElement || !/^(zw-lc-in$|zw-chat-in$|zw-chip-in$|zw-pal$|zw-set-q$|zw-blk-in$|zw-log-q$|zw-st-|zw-int-)/.test(document.activeElement.id)) el.focus();
    });
    el.addEventListener('mouseover', function (e) {
      var mi = e.target.closest('.z-menu .it'), src = e.target.closest('[data-src]'); if (!S.menu && !src && !el.querySelector('.zw-slot.aim')) return; if (S.menu && !mi) return;
      if (mi && S.menu && S.menu.items) { S.menu.i = +mi.getAttribute('data-arg'); el.querySelectorAll('.z-menu .it').forEach(function (x) { x.classList.toggle('cur', x === mi); }); }
      el.querySelectorAll('.zw-slot.aim').forEach(function (x) { x.classList.remove('aim'); }); var a = src && slotEl(src.getAttribute('data-src')); if (a) a.classList.add('aim');
    });
    el.addEventListener('contextmenu', function (e) {
      var row = e.target.closest('.z-row[data-act="row"]'); if (!row) return; e.preventDefault();
      var b = el.getBoundingClientRect(); setFocus(row.closest('[data-slot]').getAttribute('data-slot')); S.cursor = row.getAttribute('data-arg'); var rit = byId(S.cursor); runnerMenu(rit, { x: e.clientX - b.left, y: e.clientY - b.top }, [{ l: 'Chat with an agent about this', sep: runs(rit), run: function () { chatAbout(rit.id); } }, { l: 'Navigate to…', run: function () { toast('Navigate to · ' + titleOf(rit)); } }]); render();
    });
    el.addEventListener('input', function (e) {
      if (e.target.id === 'zw-pal') { S.palette.q = e.target.value; S.palette.i = 0; render(); }
      else if (e.target.id === 'zw-chip-in') { S.chipEdit.text = e.target.value; S.sugI = 0; render(); }
      else if (e.target.id === 'zw-blk-in') S.blk.text[e.target.getAttribute('data-item')] = e.target.value;
      else if (e.target.id === 'zw-log-q') { S.log.q = e.target.value; render(); }
      else if (e.target.id === 'zw-first-in') S.first.path = e.target.value;
      else if (e.target.id === 'zw-chat-in') { S.draft[S.chatTarget] = e.target.value; }
    });
    /* the docked Keys slot follows focus without a full render */
    /* replace only when the text changes, and never under the pointer: replacing the slot
       between mousedown and mouseup swallowed clicks on its own buttons */
    function refreshKeys() {
      var ks = el.querySelector('.zw-keys'); if (!ks || ks.contains(document.activeElement) || ks.matches(':hover')) return;
      var tmp = document.createElement('div'); tmp.innerHTML = renderKeysSlot(null);
      var nb = tmp.firstChild.querySelector('.zk-body'), ob = ks.querySelector('.zk-body'), nt = tmp.firstChild.querySelector('.t'), ot = ks.querySelector('.t');
      if (ob.innerHTML !== nb.innerHTML) ob.innerHTML = nb.innerHTML;
      if (ot && nt && ot.textContent !== nt.textContent) { ot.textContent = nt.textContent; ot.setAttribute('data-tip', nt.textContent); }
    }
    el.addEventListener('focusin', function () { setTimeout(refreshKeys, 0); });
    el.addEventListener('focusout', function () { setTimeout(refreshKeys, 0); });
    el.addEventListener('focusin', function (e) { var sl = e.target.id === 'zw-chat-in' && e.target.closest('[data-slot]').getAttribute('data-slot'); if (sl && S.focus !== sl) { setFocus(sl); render(); } });
    /* dividers: drag to resize; one drag is one undoable change */
    el.addEventListener('pointerdown', function (e) {
      var d = e.target.closest('.zw-div'); if (!d || e.button) return; e.preventDefault(); e.stopPropagation();
      var path = d.getAttribute('data-div'), n = splitAt(path), box = d.parentNode, h = n.axis === 'h', moved = false; d.classList.add('on'); try { d.setPointerCapture(e.pointerId); } catch (x) { /* pointer already gone */ }
      function mv(ev) { var r = box.getBoundingClientRect(); if (moveDivider(path, h ? (ev.clientX - r.left - 3) / (r.width - 6) : (ev.clientY - r.top - 3) / (r.height - 6))) moved = true; }
      function up() { d.removeEventListener('pointermove', mv); d.removeEventListener('pointerup', up); d.removeEventListener('pointercancel', up); if (moved) hint = 'Resized slots'; render(); el.focus(); }
      d.addEventListener('pointermove', mv); d.addEventListener('pointerup', up); d.addEventListener('pointercancel', up);
    });
    /* the log's window: its title bar moves it, its corner resizes it */
    el.addEventListener('pointerdown', function (e) {
      var win = e.target.closest('.zw-win'), w = S.logWin; if (!win || !w || e.button) return;
      var bar = e.target.closest('.zw-win-bar') && !e.target.closest('[data-act]'), x = e.clientX - w.x, y = e.clientY - w.y;
      function mv(ev) { if (!bar) return; w.x = ev.clientX - x; w.y = Math.max(0, ev.clientY - y); win.style.left = w.x + 'px'; win.style.top = w.y + 'px'; }
      function up() { window.removeEventListener('pointermove', mv, true); window.removeEventListener('pointerup', up, true); window.removeEventListener('pointercancel', up, true); w.w = win.offsetWidth; w.h = win.offsetHeight; }
      if (bar) e.preventDefault();
      window.addEventListener('pointermove', mv, true); window.addEventListener('pointerup', up, true); window.addEventListener('pointercancel', up, true);
    });
    var push = null;
    function endPush() { if (!push) return; var p = push; push = null; if (p.moved) hint = 'Resized ' + slotName(S.focus); render(); }
    el.addEventListener('keyup', function (e) { if (push && (/^Arrow/.test(e.key) || e.key === 'Meta' || e.key === 'Control' || e.key === 'Alt' || e.key === 'Shift')) endPush(); });
    el.addEventListener('focusout', function (e) { if (push && !el.contains(e.relatedTarget)) endPush(); });
    el.addEventListener('blur', function () { setTimeout(function () { el.classList.toggle('blurred', !el.contains(document.activeElement)); }, 0); }, true);
    el.addEventListener('focus', function () { el.classList.remove('blurred'); }, true);

    el.addEventListener('keydown', function (e) {
      var k = e.key, mod = e.metaKey || e.ctrlKey, id = e.target.id;
      if (k === 'F1' && e.shiftKey) { e.preventDefault(); toggleKeys(); render(); return; }
      if (k === 'F1' && S.help) { e.preventDefault(); S.help = false; render(); el.focus(); return; }
      if (k === 'F1' && (id === 'zw-chip-in' || id === 'zw-chat-in' || id === 'zw-blk-in' || (id || '').indexOf('zw-int-') === 0)) { e.preventDefault(); S.help = true; render(); return; }
      if (S.palette) {
        if (k === 'F1') { e.preventDefault(); S.help = true; render(); return; }
        var f = flatPalette();
        if (k === 'Escape') { e.preventDefault(); if (S.palette.page === 'actions' && S.palette.back) { var bk = S.palette.back; S.palette = { page: 'search', q: bk.q, i: bk.i }; } else { S.palette = null; el.focus(); } render(); }
        else if (k === 'ArrowDown' || k === 'ArrowUp') {
          e.preventDefault();
          if (e.altKey) { var si = f[S.palette.i] ? f[S.palette.i].si : 0, tgt = si + (k === 'ArrowDown' ? 1 : -1), ix = f.findIndex(function (x) { return x.si === tgt; }); if (ix >= 0) S.palette.i = ix; }
          else S.palette.i = Math.max(0, Math.min(f.length - 1, S.palette.i + (k === 'ArrowDown' ? 1 : -1)));
          render();
        } else if (k === 'Enter') { e.preventDefault(); runPalette(e.shiftKey); }
        return;
      }
      if (S.report) {
        if (k === 'Escape') { e.preventDefault(); reportAct('close'); }
        else if (k === 'Enter' && (e.metaKey || e.ctrlKey)) { e.preventDefault(); reportAct('save'); }
        return;
      }
      if (S.first) { if (k === 'Enter' && e.target.id === 'zw-first-in') { e.preventDefault(); firstGo(); } return; }
      if (S.conflict) {
        e.preventDefault(); var cn = CONFLICTS[S.conflict.kind].choices.length + 1;
        if (k === 'Escape') { S.conflict = null; el.focus(); toast('Nothing changed'); }
        else if (k === 'ArrowDown' || k === 'ArrowUp') { S.conflict.i = (S.conflict.i + (k === 'ArrowDown' ? 1 : cn - 1)) % cn; render(); }
        else if (k === 'Enter') cflChoose(S.conflict.i);
        else if (/^[1-9]$/.test(k) && +k <= cn) cflChoose(+k - 1);
        return;
      }
      if (S.help && (k === 'Escape' || k === '?')) { S.help = false; render(); el.focus(); return; }
      if (S.menu) {
        if (k === 'Escape') { S.menu = null; render(); el.focus(); }
        else if (k === 'ArrowDown' || k === 'ArrowUp') { e.preventDefault(); var n = el.querySelectorAll('.z-menu .it').length; S.menu.i = (S.menu.i + (k === 'ArrowDown' ? 1 : n - 1)) % n; render(); }
        else if (k === 'Enter') { var its = el.querySelectorAll('.z-menu .it'); if (its[S.menu.i]) its[S.menu.i].click(); }
        return;
      }
      if (mod && (k === 'k' || k === 'K')) { e.preventDefault(); openPalette(); return; }
      if (k === 'F1') { e.preventDefault(); S.help = true; render(); return; }
      /* a text field keeps its own undo until the edit is applied */
      if (mod && !e.altKey && (k === 'z' || k === 'Z') && !/^(INPUT|TEXTAREA)$/.test(e.target.tagName)) { e.preventDefault(); if (e.shiftKey) redo(); else undo(); render(); el.focus(); return; }
      if (mod && e.altKey && e.code === 'KeyV') { e.preventDefault(); openBarMenu('views'); return; }
      if (mod && k === ',') { e.preventDefault(); if (S.surface === 'settings') closeSettings(); else openSettings(); render(); el.focus(); return; }
      var dir = { ArrowLeft: 'left', ArrowRight: 'right', ArrowUp: 'up', ArrowDown: 'down' }[k];
      if (S.surface === 'settings' && mod && e.altKey && dir) { e.preventDefault(); S.sf = Math.max(0, Math.min(S.page === 'flow' && !S.setQ ? 2 : 1, S.sf + (dir === 'right' ? 1 : dir === 'left' ? -1 : 0))); render(); el.focus(); return; }
      if (!mod && !e.altKey && (k === 't' || k === 'T') && kindOf(S.focus) === 'inspector' && S.surface === 'view' && !/^(INPUT|TEXTAREA)$/.test(e.target.tagName)) { var ti = byId(shownIn(slotOf(S.focus))); if (ti && productOf(ti)) { e.preventDefault(); implAct('impltake'); render(); return; } }
      if (S.surface === 'view') {
        if (mod && e.altKey && e.code === 'KeyP' && FOLLOWS[kindOf(S.focus)]) { e.preventDefault(); followMenu(S.focus); return; }
        if (mod && e.altKey && e.code === 'KeyL') { e.preventDefault(); openBarMenu('layout'); return; }
        if (mod && !e.altKey && (k === 'p' || k === 'P')) { e.preventDefault(); openPalette('', 'panel'); return; }
        if (mod && e.altKey && dir && e.shiftKey) {
          e.preventDefault(); if (S.focus === 'float') return; if (!push) push = { moved: false };
          var was = JSON.stringify(S.tree), path = pushEdge(dir, 12); if (path === null) return; if (JSON.stringify(S.tree) !== was) push.moved = true;
          el.querySelectorAll('.zw-div.on').forEach(function (x) { x.classList.remove('on'); }); el.querySelector('[data-div="' + path + '"]').classList.add('on'); return;
        }
        if (mod && e.altKey && dir) {
          e.preventDefault(); if (S.focus === 'float') { closeFloat(); render(); el.focus(); return; }
          var nb = neighbor(S.focus, dir); if (!nb) return; setFocus(nb); render(); var nt = kindOf(nb) === 'conversation' && slotEl(nb).querySelector('#zw-chat-in'); if (nt) nt.focus(); else el.focus(); return;
        }
      }
      if (id === 'zw-chat-in') {
        if (k === 'Enter' && mod) { e.preventDefault(); send(); }
        else if (k === 'Escape') { el.focus(); }
        return;
      }
      if (id === 'zw-blk-in') { if (k === 'Enter') { e.preventDefault(); opsAct('text', e.target.getAttribute('data-item')); el.focus(); render(); } else if (k === 'Escape') { e.preventDefault(); S.blk.note = false; if (S.blk.secret) { delete S.blk.text[S.blk.secret]; S.blk.secret = null; } el.focus(); render(); } return; }
      if (id === 'zw-chip-in') {
        var sug = suggestions();
        if (k === 'ArrowDown' || k === 'ArrowUp') { e.preventDefault(); S.sugI = Math.max(0, Math.min(sug.length - 1, S.sugI + (k === 'ArrowDown' ? 1 : -1))); render(); }
        else if (k === 'Enter') { e.preventDefault(); var txt = parseChip(S.chipEdit.text) ? S.chipEdit.text : (sug[S.sugI] ? sug[S.sugI].text : S.chipEdit.text); chipApply(txt); render(); el.focus(); }
        else if (k === 'Escape') { e.preventDefault(); S.chipEdit = null; render(); el.focus(); }
        else if (k === ',' && /^show /i.test(S.chipEdit.text)) {
          var parts = S.chipEdit.text.slice(5).split(','), last = parts.pop().trim().toLowerCase();
          var F = ['Item type', 'Type', 'Status', 'Phase', 'Agent cost', 'Tags', 'ID', 'Completed'].filter(function (x) { return x.toLowerCase().indexOf(last) === 0; });
          if (F.length === 1 || (last && F.length)) { e.preventDefault(); parts.push(' ' + titleField(F[0])); S.chipEdit.text = 'Show' + parts.join(',').replace(/^\s*/, ' ') + ', '; render(); }
        }
        return;
      }
      if (S.surface === 'settings') {
        settingsKey(e, k, id);
        return;
      }
      if (k === '?') { S.help = true; render(); return; }
      var fk = kindOf(S.focus);
      if (fk === 'empty') {
        if (k === 'Enter') { e.preventDefault(); openPalette('', 'panel'); }
        return;
      }
      if (fk === 'log' && !mod) {
        if (id === 'zw-log-q') { if (k === 'Escape' || k === 'Enter' || k === 'ArrowDown') { e.preventDefault(); if (k === 'Escape' && S.log.q) S.log.q = ''; else { el.focus(); if (k !== 'Escape') logStep(0); } render(); } return; }
        if (k === 'ArrowDown' || k === 'ArrowUp') { e.preventDefault(); logStep(k === 'ArrowDown' ? 1 : -1); render(); return; }
        if (k === '/') { e.preventDefault(); el.querySelector('#zw-log-q').focus(); return; }
        if (k === 'l' || k === 's') { var lk = k === 'l' ? 'level' : 'source', lo = k === 'l' ? ['All', 'Warnings', 'Errors'] : ['All', 'App', 'Daemon', 'Tools']; S.log[lk] = lo[(lo.indexOf(S.log[lk]) + 1) % lo.length]; render(); return; }
        if (k === 'Escape' && S.log.cur !== null) { S.log.cur = null; render(); return; }
      }
      if (fk === 'activity' && k !== 'Escape') {
        var hr = histRows(), hi = hr.findIndex(function (h) { return h.id === S.histId; });
        if (k === 'ArrowDown' || k === 'ArrowUp') { e.preventDefault(); var hn = hr[hi + (k === 'ArrowDown' ? 1 : -1)]; if (hn) S.histId = hn.id; render(); }
        else if (k === 'Enter' && hr[hi]) { e.preventDefault(); goTo(hr[hi].id); render(); }
        return;
      }
      if ((fk === 'shepherd' || fk === 'blockers') && opsKey(e, k, fk)) return;
      if (k === 'Escape' && S.focus === 'float' && !(fk === 'collection' && (S.stripFocus || markedCount()))) { e.preventDefault(); closeFloat(); render(); el.focus(); return; }
      /* answer the decision in the focused inspector or conversation */
      if (/^[1-9]$/.test(k) && (fk === 'inspector' || fk === 'conversation')) {
        var did = fk === 'inspector' ? iid() : S.chatTarget, dit = byId(did);
        if (dit && dit.decision && !dit.decision.answer && +k <= dit.decision.options.length) { if (dit.decision.kind === 'draft') { if (k === '1') showBrief(did); } else answer(did, +k - 1); render(); }
        return;
      }
      if (fk !== 'collection') return;
      if (S.stripOpen && S.stripFocus) {
        if (k === 'ArrowLeft' || k === 'ArrowRight') { e.preventDefault(); S.chipSel = Math.max(0, Math.min(S.chips.length - 1, S.chipSel + (k === 'ArrowRight' ? 1 : -1))); render(); return; }
        if (k === 'Home') { S.chipSel = 0; render(); return; }
        if (k === 'End') { S.chipSel = S.chips.length - 1; render(); return; }
        if (k === 'Enter') { e.preventDefault(); if (S.chips[S.chipSel]) S.chipEdit = { idx: S.chipSel, text: chipText(S.chips[S.chipSel]) }; S.sugI = 0; render(); return; }
        if (k === ' ') { e.preventDefault(); S.chipEdit = { idx: S.chips.length, text: '' }; S.sugI = 0; render(); return; }
        if (k === 'Backspace' || k === 'Delete') { e.preventDefault(); if (S.chips[S.chipSel]) { S.chips.splice(S.chipSel, 1); S.chipSel = Math.max(0, S.chipSel - 1); saveConfig(); } render(); return; }
        if (k === 'Escape' || k === 'ArrowDown' || k === 'Tab') { e.preventDefault(); S.stripFocus = false; if (k === 'Escape') S.stripOpen = false; render(); return; }
        return;
      }
      if (k === '/') { e.preventDefault(); S.stripOpen = true; S.stripFocus = true; S.chipSel = 0; render(); return; }
      if (k === 'ArrowDown' || k === 'ArrowUp') {
        e.preventDefault();
        if (e.altKey) { var rows = visibleRows(), i = rows.findIndex(function (r) { return r.id === S.cursor; }), d = k === 'ArrowDown' ? 1 : -1; for (var j = i + d; rows[j]; j += d) if (rows[j].kind === 'group') { S.cursor = rows[j].id; break; } }
        else { if (k === 'ArrowUp' && S.stripOpen && visibleRows()[0] && visibleRows()[0].id === S.cursor) { S.stripFocus = true; render(); return; } moveCursor(k === 'ArrowDown' ? 1 : -1, e.shiftKey); }
        render(); return;
      }
      if (k === ' ') { e.preventDefault(); if (S.cursor.indexOf('g:') !== 0) S.marks[S.cursor] = !S.marks[S.cursor]; render(); return; }
      if (k === 'ArrowLeft' || k === 'ArrowRight') {
        e.preventDefault();
        var row = visibleRows().filter(function (r) { return r.id === S.cursor; })[0]; if (!row) return;
        if (row.kind === 'group') S.collapsed[row.id] = k === 'ArrowLeft';
        else if (S.chips.some(function (c) { return c.kind === 'nest'; })) S.collapsed['n:' + row.id] = k === 'ArrowLeft';
        else if (k === 'ArrowLeft' && row.group) S.cursor = 'g:' + row.group;
        render(); return;
      }
      if (k === 'Enter' && e.shiftKey) { e.preventDefault(); var cr = slotEl(S.focus).querySelector('.z-pane .cur'), b = el.getBoundingClientRect(), rr = cr ? cr.getBoundingClientRect() : { left: 200, bottom: 200 }; S.menu = { kind: 'scope', x: rr.left - b.left + 40, y: rr.bottom - b.top + 2, i: markedCount() ? 1 : 0 }; render(); return; }
      if (k === 'Enter') { e.preventDefault(); if (S.cursor.indexOf('g:') === 0) S.collapsed[S.cursor] = !S.collapsed[S.cursor]; else { select(S.cursor, S.focus); showItem(S.cursor); } render(); return; }
      if (k === 'Escape') { if (markedCount()) { S.marks = {}; render(); } }
    });
    /* clicking a chip strip focuses it for keyboard browsing */
    el.addEventListener('mousedown', function (e) { var sl = e.target.closest('[data-slot]'); if (sl && S.surface === 'view') setFocus(sl.getAttribute('data-slot')); if (e.target.closest('.z-strip')) S.stripFocus = true; else if (e.target.closest('.z-pane')) S.stripFocus = false; });

    setTimeout(function () { finishTurn('WORK-CHIPS', { who: 'agent', text: 'Done: the parser is its own module now, and the renderer only reads parsed chips.', changes: [{ kind: 'recorded', text: 'Split plan step 3 into parse and render' }] }); }, 12000);
    render();
    if (opts.view && S.views[opts.view]) { openView(opts.view); render(); }
    if (opts.palette) openPalette(opts.palette === true ? '' : opts.palette);
    if (opts.autofocus !== false && !opts.palette) el.focus();
    return { state: S, render: render, step: function (n) { for (n = n || 1; n > 0; n--) opsTick(); render(); } };
  }

  window.TodZ = window.TodZ || {};
  Object.assign(window.TodZ, {
    SETTINGS: SETTINGS, icon: icon, Button: Button, Badge: Badge, StatusIcon: StatusIcon, RowIcons: RowIcons, GraphView: GraphView, bindGraphViews: bindGraphViews, graphKey: graphKey, IntegerField: IntegerField, bindIntegerFields: bindIntegerFields, TypeIcon: TypeIcon, ChatIcon: ChatIcon, ConfigStrip: ConfigStrip, CollectionRow: CollectionRow, DecisionCard: DecisionCard,
    Window: mountWindow, mountWindow: mountWindow, CommandPalette: function (el, q) { return mountWindow(el, { palette: q || true }); }, Shepherd: function (el) { return mountWindow(el, { view: 'Shepherding', autofocus: false }); }, ResolveBlockers: function (el) { return mountWindow(el, { view: 'Resolve blockers', autofocus: false }); }, seed: seed, CONFIGS: CONFIGS
  });
})();
