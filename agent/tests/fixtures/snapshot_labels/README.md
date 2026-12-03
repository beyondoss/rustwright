# Snapshot label fixtures

Assertion inputs for `agent/tests/snapshot_labels.rs`. The test never rewrites them.

| Artifact | Provenance | SHA-256 |
|---|---|---|
| `snapshot_baseline.js` | `agent/src/snapshot.js` as shipped at `97c7911` (`git show 97c7911:agent/src/snapshot.js`), before the label index replaced the per-element `el.labels` probe. Frozen on purpose: it is the walk output the label index must reproduce byte for byte. Do not refresh it; a deliberate change to the walk's output gets its own baseline. | `7d582c999b66ee4c4d1e4952f20d070a910ac345bc523af4eaf27331c68a3764` |
| `tiny.html` | CAPY-19 fixture, 13 elements. | |
| `small.html` | CAPY-19 fixture, 3,102 elements; the shipped walk completes on it. | |
| `forms.html` | CAPY-19 fixture, 250 controls / 250 labels, including 30 `for=` labels pointing at one button. | |
| `heavy.html` | CAPY-19 fixture, 21,916 elements (18,911 visible), 5,005 buttons, no `<label>` elements. | |
| `huge.html` | Authored for the load-independence gate: 60,003 elements built at load, past the 50,000-element construction valve, so every run's cut point is observable. Fixed content, no timers. | |
| `text-huge.html` | Authored for the load-independence gate: 20,002 elements carrying 200,000 text nodes, so the visited-node valve cuts before the element valve. Fixed content, no timers. | |
| `synthetic-labels.html` | Authored for this gate: `for=` before and after its control, implicit wrapping, several labels per control in mixed order, nested labels, a dangling `for=`, `for=` to a non-labelable element, `for=""`, a label wrapping two controls, a label whose first labelable descendant is behind a `div`, duplicate ids, a label inside a `<template>`, and a control inside an open shadow root. | |

The four CAPY-19 pages are reproduced unchanged so the equivalence claim is measured on the same
inputs the report used; `synthetic-labels.html` is the page the report's "four test pages plus a
synthetic one" acceptance criterion names.

The shadow root in `synthetic-labels.html` documents a boundary rather than exercising it: the
snapshot walk traverses `childNodes` from `document.body` and never enters a shadow tree, so a
shadow control is never visited and never needs a name. `label.control` agrees with `el.labels`
inside a shadow tree too (both stay in their own tree scope), which is why the fixture can contain
one without affecting the outline comparison.
