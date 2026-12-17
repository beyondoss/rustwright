(options) => {
  // This script intentionally executes in the page's main world, matching the
  // established snapshot trust boundary: page JavaScript can observe or patch it.
  const MAX_NAME = 120;
  const MAX_LINES = 1200;
  const MAX_ELEMENTS = 50000;
  // Construction is bounded by the nodes the walk visits, never by a clock.
  // A wall-clock valve cut the tree wherever the box happened to reach in
  // 250 ms, so the same page answered differently on a busy machine: the cut
  // moved and every ref after it named a different element. Both bounds here
  // are counts, so the same DOM truncates at the same node, at the same cost,
  // on any machine. Elements are the expensive visit (a style resolve and a
  // layout box each) and MAX_ELEMENTS already bounds them; this second bound
  // covers text-node visits, which nothing else caps, at four visits per
  // budgeted element. The largest fixture (21,916 elements) visits 41,016.
  const MAX_NODES = 200000;
  const MAX_FIND_MATCHES = 20;
  const {
    startRef,
    target = null,
    maxDepth = null,
    boxes = false,
    mask,
    find = null,
  } = options;
  const elementLimit = MAX_ELEMENTS;
  const nodeLimit = MAX_NODES;
  // Compile fallible page-owned input before touching the previous snapshot's
  // DOM refs. If RegExp is invalid or page-patched to throw, actor and DOM ref
  // state both remain on the last committed snapshot.
  const findExpression = find && find.kind === 'regex'
    ? new RegExp(find.pattern, find.flags) : null;
  const root = target === null ? document.body : document.querySelector(target);
  const trackingKey = Symbol.for('rustwright.mcp.sensitiveSnapshot');
  const tracking = globalThis[trackingKey];
  const sensitiveNodes = new Set();
  const aggregateSensitive = new Set();
  if (tracking
      && tracking.sensitiveNodes instanceof WeakSet
      && tracking.sensitiveNodeRefs instanceof Set) {
    for (const reference of tracking.sensitiveNodeRefs) {
      const node = reference && typeof reference.deref === 'function'
        ? reference.deref() : null;
      if (!node) {
        tracking.sensitiveNodeRefs.delete(reference);
        continue;
      }
      if (!node.isConnected) continue;
      sensitiveNodes.add(node);
      for (let ancestor = node; ancestor; ancestor = ancestor.parentElement) {
        aggregateSensitive.add(ancestor);
      }
    }
  }

  const ROLE_BY_TAG = {
    A: 'link', BUTTON: 'button', SELECT: 'combobox', TEXTAREA: 'textbox',
    H1: 'heading', H2: 'heading', H3: 'heading', H4: 'heading', H5: 'heading',
    H6: 'heading', IMG: 'img', NAV: 'navigation', MAIN: 'main', HEADER: 'banner',
    FOOTER: 'contentinfo', FORM: 'form', TABLE: 'table', UL: 'list', OL: 'list',
    LI: 'listitem', DIALOG: 'dialog', SUMMARY: 'button', LABEL: 'label',
    OPTION: 'option', ARTICLE: 'article', SECTION: 'region', ASIDE: 'complementary',
  };
  const INPUT_ROLES = {
    button: 'button', submit: 'button', reset: 'button', checkbox: 'checkbox',
    radio: 'radio', range: 'slider', search: 'searchbox',
  };
  const ARIA_ROLES = new Set([
    'alert', 'alertdialog', 'application', 'article', 'banner', 'blockquote',
    'button', 'caption', 'cell', 'checkbox', 'code', 'columnheader', 'combobox',
    'complementary', 'contentinfo', 'definition', 'deletion', 'dialog', 'directory',
    'document', 'emphasis', 'feed', 'figure', 'form', 'generic', 'grid', 'gridcell',
    'group', 'heading', 'img', 'insertion', 'link', 'list', 'listbox', 'listitem',
    'log', 'main', 'marquee', 'math', 'menu', 'menubar', 'menuitem',
    'menuitemcheckbox', 'menuitemradio', 'meter', 'navigation', 'none', 'note',
    'option', 'paragraph', 'presentation', 'progressbar', 'radio', 'radiogroup',
    'region', 'row', 'rowgroup', 'rowheader', 'scrollbar', 'search', 'searchbox',
    'separator', 'slider', 'spinbutton', 'status', 'strong', 'subscript',
    'superscript', 'switch', 'tab', 'table', 'tablist', 'tabpanel', 'term',
    'textbox', 'time', 'timer', 'toolbar', 'tooltip', 'tree', 'treegrid', 'treeitem',
  ]);
  const INTERACTIVE_ROLES = new Set([
    'button', 'checkbox', 'gridcell', 'link', 'menuitem', 'menuitemcheckbox',
    'menuitemradio', 'option', 'progressbar', 'radio', 'scrollbar', 'searchbox',
    'slider', 'spinbutton', 'switch', 'tab', 'tabpanel', 'textbox', 'treeitem',
    'combobox', 'grid', 'listbox', 'menu', 'menubar', 'radiogroup', 'tablist',
    'tree', 'treegrid',
  ]);
  const SKIP_TAGS = new Set([
    'SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'META', 'LINK', 'HEAD', 'SVG', 'PATH',
  ]);
  const cleanText = (value) => String(value || '').trim().replace(/\s+/g, ' ');
  const containsSensitiveNode = (el) => sensitiveNodes.has(el);
  const hasSensitiveDescendant = (el) => aggregateSensitive.has(el);
  const styleOf = (el) => getComputedStyle(el);
  const roleOf = (el) => {
    if (!containsSensitiveNode(el)) {
      const explicit = el.getAttribute('role');
      if (explicit) {
        const recognized = explicit.toLowerCase().split(/\s+/)
          .find((role) => ARIA_ROLES.has(role));
        if (recognized) return recognized;
      }
    }
    if (el.tagName === 'INPUT') {
      const type = (el.getAttribute('type') || 'text').toLowerCase();
      return INPUT_ROLES[type] || 'textbox';
    }
    const nativeRole = ROLE_BY_TAG[el.tagName];
    if (nativeRole) return nativeRole;
    if (containsSensitiveNode(el)
        && (el.hasAttribute('onclick') || el.tabIndex >= 0)) return 'generic';
    return null;
  };
  const directRenderedText = (el) => {
    const nodes = el.childNodes;
    let text = '';
    for (let index = 0; index < nodes.length; index += 1) {
      const child = nodes[index];
      if (child.nodeType !== 3) continue;
      const part = cleanText(child.nodeValue);
      if (!part) continue;
      text = text ? `${text} ${part}` : part;
    }
    return text;
  };
  // Reading `el.labels` per labelable element constructs a live LabelsNodeList,
  // and Blink's live-list invalidation bookkeeping is quadratic in the number of
  // such lists (253 µs per button at 5,005 buttons), which made a snapshot of a
  // large page take seconds and, under the former wall-clock bound, deliver a
  // silently partial tree. `label.control` is the same association without the
  // NodeList: labels whose control is this element, in tree order. This index covers the document tree only, which is
  // every element the walk can reach: it descends `childNodes` from the root
  // and never enters a shadow tree. `el.labels` answers from the label's own
  // tree scope, so a walker extended across shadow boundaries must build this
  // per root instead — a document-wide index would silently drop shadow labels.
  const labelsByControl = new Map();
  for (const label of document.querySelectorAll('label')) {
    const control = label.control;
    if (!control) continue;
    const labels = labelsByControl.get(control);
    if (labels) labels.push(label); else labelsByControl.set(control, [label]);
  }
  const nameOf = (el) => {
    if (containsSensitiveNode(el)) return { value: '', source: 'masked' };
    const labelled = el.getAttribute('aria-labelledby');
    if (labelled) {
      const labelledNodes = labelled.split(/\s+/)
        .map((id) => document.getElementById(id)).filter(Boolean);
      if (labelledNodes.some(
        (node) => containsSensitiveNode(node) || hasSensitiveDescendant(node),
      )) return { value: '', source: 'masked' };
      const parts = labelledNodes.map((node) => cleanText(node.textContent));
      if (parts.length) return { value: parts.join(' '), source: 'semantic' };
    }
    const ariaLabel = el.getAttribute('aria-label');
    if (ariaLabel) return { value: ariaLabel, source: 'semantic' };
    const labels = labelsByControl.get(el);
    if (labels) {
      if (labels.some(
        (label) => containsSensitiveNode(label) || hasSensitiveDescendant(label),
      )) return { value: '', source: 'masked' };
      return { value: cleanText(labels[0].textContent), source: 'semantic' };
    }
    const direct = el.getAttribute('alt') || el.getAttribute('title')
      || el.getAttribute('placeholder');
    if (direct) return { value: direct, source: 'semantic' };
    if (el.tagName === 'INPUT' || el.tagName === 'SELECT' || el.tagName === 'TEXTAREA') {
      return { value: el.getAttribute('name') || '', source: 'semantic' };
    }
    if (hasSensitiveDescendant(el)) return { value: '', source: 'masked' };
    return { value: directRenderedText(el), source: 'rendered' };
  };
  const enclosingBox = (rect) => {
    if (rect.width <= 0 || rect.height <= 0) return null;
    const left = Math.floor(rect.left);
    const top = Math.floor(rect.top);
    const right = Math.ceil(rect.right);
    const bottom = Math.ceil(rect.bottom);
    return [left, top, right - left, bottom - top];
  };

  // Phase 1: construct a masked, deterministic pre-order subset. This is
  // iterative so deeply nested lower-page controls do not hit the JS call stack.
  const construct = () => {
    if (!root) {
      return { roots: [], covered: 0, incomplete: false, reason: null };
    }
    const roots = [];
    const stack = [{ kind: 'element', el: root, parent: null, depth: 0 }];
    let visited = 0;
    let covered = 0;
    let incomplete = false;
    let reason = null;
    while (stack.length) {
      if (visited >= nodeLimit) {
        incomplete = true;
        reason = 'node budget';
        break;
      }
      const item = stack.pop();
      visited += 1;
      if (item.kind === 'text') {
        if (!item.masked) {
          const text = cleanText(item.value);
          if (text) item.parent.children.push(text);
        }
        continue;
      }
      if (covered >= elementLimit) {
        incomplete = true;
        reason = 'element limit';
        break;
      }
      covered += 1;
      const { el, parent, depth } = item;
      if (maxDepth !== null && depth > maxDepth) continue;
      const tag = String(el.tagName || '').toUpperCase();
      if (SKIP_TAGS.has(tag) || el.namespaceURI === 'http://www.w3.org/2000/svg') continue;
      if (el.getAttribute('aria-hidden') === 'true') continue;
      const style = styleOf(el);
      if (style.display === 'none' || style.visibility === 'hidden') continue;
      const rect = el.getBoundingClientRect();
      // `display: contents` has no box of its own but its children render, so
      // an empty rect there must not drop the subtree (MDN wraps its whole
      // article in <main style="display: contents">).
      const boxless = style.display === 'contents';
      if (!(rect.width > 0 || rect.height > 0 || tag === 'OPTION' || boxless)) continue;
      const role = roleOf(el);
      const name = nameOf(el);
      // Marker precedence is semantic role, then explicit DOM markers, then
      // the nearest cursor:pointer boundary. Listener-only targets are not
      // introspectable and intentionally remain a documented miss.
      let marker = null;
      if (INTERACTIVE_ROLES.has(role) || (role === 'separator' && el.tabIndex >= 0)) {
        marker = 'semantic';
      } else if (el.hasAttribute('onclick') || typeof el.onclick === 'function'
          || el.tabIndex >= 0) {
        marker = 'explicit';
      } else if (style.cursor === 'pointer') {
        const parentStyle = el.parentElement ? styleOf(el.parentElement) : null;
        if (!parentStyle || parentStyle.cursor !== 'pointer') marker = 'pointer';
      }
      const node = {
        el,
        parent,
        role,
        name: name.value,
        nameSource: name.source,
        clickRoot: marker !== null,
        marker,
        children: [],
        attrs: [],
      };
      if (/^H[1-6]$/.test(tag)) node.attrs.push(`level=${tag[1]}`);
      if (tag === 'A' && el.href && !containsSensitiveNode(el)) {
        node.attrs.push(`href=${el.getAttribute('href')}`);
      }
      if (el.disabled) node.attrs.push('disabled');
      if (el.checked) node.attrs.push('checked');
      if ((tag === 'INPUT' || tag === 'TEXTAREA') && el.value) {
        const password = tag === 'INPUT'
          && (el.getAttribute('type') || 'text').toLowerCase() === 'password';
        node.attrs.push(password || containsSensitiveNode(el)
          ? `value=${mask}` : `value="${String(el.value).slice(0, 60)}"`);
      }
      if (boxes) {
        const box = enclosingBox(el.getBoundingClientRect());
        if (box) node.attrs.push(`box=${box.join(',')}`);
      }
      if (tag === 'IFRAME' || tag === 'FRAME') {
        node.role = 'iframe';
        node.name = containsSensitiveNode(el) ? ''
          : el.getAttribute('title') || el.getAttribute('name')
            || el.getAttribute('src') || '';
        node.nameSource = 'semantic';
        node.attrs.push('content not captured');
      }
      if (parent) parent.children.push(node); else roots.push(node);
      if (tag === 'IFRAME' || tag === 'FRAME') continue;
      const children = Array.from(el.childNodes || []);
      for (let index = children.length - 1; index >= 0; index -= 1) {
        const child = children[index];
        if (child.nodeType === 1) {
          stack.push({ kind: 'element', el: child, parent: node, depth: depth + 1 });
        } else if (child.nodeType === 3) {
          stack.push({
            kind: 'text', value: child.nodeValue, parent: node,
            masked: containsSensitiveNode(el),
          });
        }
      }
    }
    return { roots, covered, incomplete, reason };
  };

  const missing = target === null
    ? '- (page has no body yet)'
    : '- (snapshot target is no longer available)';
  for (const el of document.querySelectorAll('[data-rustwright-ref]')) {
    el.removeAttribute('data-rustwright-ref');
  }
  if (!root) {
    return find ? {
      find: { matches: [], totalMatches: 0, coveredElements: 0,
        incomplete: false, reason: null },
      nextRef: startRef,
    } : {
      outline: missing, units: [missing], rendererIncomplete: null,
      nextRef: startRef,
    };
  }
  const rangesOf = (numbers) => {
    // [start, end) pairs over the sorted numbers, so a re-snapshot of a heavy
    // page reports a handful of spans rather than one entry per element.
    const sorted = numbers.slice().sort((a, b) => a - b);
    const ranges = [];
    for (const number of sorted) {
      const last = ranges[ranges.length - 1];
      if (last && last[1] === number) last[1] = number + 1;
      else ranges.push([number, number + 1]);
    }
    return ranges;
  };
  const constructed = construct();

  // Phase 2: assign current refs only to the masked, constructed subset.
  // Refs are assigned contiguously from refCounter, so the actor derives the
  // valid set from nextRef; shipping an array of every ref would serialize,
  // parse and copy one string per element for no information.
  //
  // A ref names an element, not a snapshot: an element that was given a ref by
  // an earlier snapshot keeps it while its role and accessible name are
  // unchanged, so an agent can issue several actions from one snapshot. A node
  // whose role or name changed is a different target (a recycled list row, a
  // relabelled button) and gets a fresh number, as does a duplicate left by a
  // page cloning a marked node. The registry is keyed by element in a
  // Symbol-keyed WeakMap, so it dies with the document and adds no attribute.
  const registryKey = Symbol.for('rustwright.refs');
  let registry = globalThis[registryKey];
  if (!(registry instanceof WeakMap)) {
    registry = new WeakMap();
    globalThis[registryKey] = registry;
  }
  const taken = new Set();
  const reused = [];
  let refCounter = startRef;
  const nodes = [];
  const assignment = constructed.roots.slice().reverse();
  while (assignment.length) {
    const node = assignment.pop();
    nodes.push(node);
    if (node.marker !== null) {
      const fingerprint = `${node.role}\u0000${node.name}`;
      const known = registry.get(node.el);
      let number;
      if (known && known.fingerprint === fingerprint && known.number < startRef
          && !taken.has(known.number)) {
        number = known.number;
        reused.push(number);
      } else {
        number = refCounter;
        refCounter += 1;
        registry.set(node.el, { number, fingerprint });
      }
      taken.add(number);
      const ref = `e${number}`;
      node.ref = ref;
      node.el.setAttribute('data-rustwright-ref', ref);
    }
    for (let index = node.children.length - 1; index >= 0; index -= 1) {
      if (typeof node.children[index] !== 'string') assignment.push(node.children[index]);
    }
  }

  const displayRole = (node) => node.role || 'generic';
  const clippedName = (name) => name.length > MAX_NAME ? `${name.slice(0, MAX_NAME)}…` : name;
  const summary = (node) => {
    const parts = [displayRole(node)];
    if (node.name) parts.push(`"${clippedName(node.name)}"`);
    for (const attr of node.attrs) parts.push(`[${attr}]`);
    if (node.ref) parts.push(`[ref=${node.ref}]`);
    return parts.join(' ');
  };
  const pathOf = (node) => {
    const path = [];
    for (let current = node; current; current = current.parent) path.push(summary(current));
    return path.reverse().join(' > ');
  };

  if (find) {
    const needle = find.kind === 'text' ? String(find.value).toLowerCase() : null;
    const matches = [];
    let totalMatches = 0;
    const accepts = (value) => {
      if (findExpression) {
        findExpression.lastIndex = 0;
        return findExpression.test(value);
      }
      return needle !== null && value.toLowerCase().includes(needle);
    };
    for (const node of nodes) {
      const own = [displayRole(node), node.name, ...node.attrs].join(' ');
      const strings = node.children.filter((child) => typeof child === 'string');
      if (!accepts([own, ...strings].join(' '))) continue;
      totalMatches += 1;
      if (matches.length < MAX_FIND_MATCHES) {
        matches.push({ path: pathOf(node), line: summary(node), ref: node.ref || null });
      }
    }
    return {
      find: {
        matches, totalMatches, coveredElements: constructed.covered,
        incomplete: constructed.incomplete, reason: constructed.reason,
      },
      nextRef: refCounter,
      reusedRefs: rangesOf(reused),
    };
  }

  // Phase 3: distill only the render tree. Constructed nodes and their ref
  // attributes stay intact.
  for (let index = nodes.length - 1; index >= 0; index -= 1) {
    const node = nodes[index];
    const merged = [];
    for (const original of node.children) {
      const child = typeof original === 'string' ? original : original.rendered;
      if (child === null) continue;
      if (typeof child === 'string' && typeof merged[merged.length - 1] === 'string') {
        merged[merged.length - 1] = cleanText(`${merged[merged.length - 1]} ${child}`);
      } else {
        merged.push(child);
      }
    }
    node.children = merged;
    if (displayRole(node) === 'img' && !node.name && !node.clickRoot) {
      node.rendered = null;
      continue;
    }
    if (node.nameSource === 'rendered') node.name = '';
    if (displayRole(node) === 'generic'
        && node.children.length === 1
        && typeof node.children[0] === 'string') {
      node.name = node.children[0];
      node.nameSource = 'inlined';
      node.children = [];
    }
    node.children = node.children.filter((child) => !(
      typeof child !== 'string'
      && displayRole(child) === 'generic'
      && !child.clickRoot
      && node.name && child.name === node.name
    ));
    if (displayRole(node) === 'generic'
        && !node.clickRoot && !node.name && node.attrs.length === 0
        && node.children.length === 1
        && typeof node.children[0] !== 'string') {
      node.rendered = node.children[0];
    } else {
      node.rendered = node;
    }
  }
  const distilled = constructed.roots
    .map((node) => node.rendered)
    .filter((node) => node !== null);
  const lines = [];
  const renderStack = distilled.map((node) => ({ node, depth: 0 })).reverse();
  let renderTruncated = false;
  while (renderStack.length) {
    if (lines.length >= MAX_LINES) {
      renderTruncated = true;
      break;
    }
    const { node, depth } = renderStack.pop();
    if (typeof node === 'string') {
      lines.push(`${'  '.repeat(depth)}- text: ${clippedName(node)}`);
      continue;
    }
    lines.push(`${'  '.repeat(depth)}- ${summary(node)}`);
    for (let index = node.children.length - 1; index >= 0; index -= 1) {
      renderStack.push({ node: node.children[index], depth: depth + 1 });
    }
  }
  let rendererIncomplete = null;
  if (constructed.incomplete || renderTruncated) {
    const causes = [];
    if (constructed.incomplete) {
      causes.push(`construction incomplete after ${constructed.covered} elements (${constructed.reason})`);
    }
    if (renderTruncated) causes.push('render truncated at 1200 lines');
    rendererIncomplete = `- … (snapshot ${causes.join('; ')})`;
    lines.push(rendererIncomplete);
  }
  return {
    outline: lines.join('\n'),
    units: lines,
    rendererIncomplete,
    nextRef: refCounter,
    reusedRefs: rangesOf(reused),
  };
}
