# Wire decoder fixtures

Each `<name>.wire.json` is a wire payload the core decoder received from a real
page, and `<name>.decoded.json` is the exact byte sequence the binary at commit
`065b37b` decoded it to. `wire_decode_tests::decoded_wire_fixtures_match_the_pristine_capture`
replays every pair and requires the same bytes.

## Provenance

Captured on 2026-12-03 by driving `rustwright-mcp` (built from `065b37b`, release,
`--locked`) over stdio against Chromium in-process, with a one-time, uncommitted
`RUX_DUMP_WIRE=<dir>` hook in `decode_wire_value_tree` that wrote each incoming
wire value and its decoded answer. The hook was reverted after capture; the
answering path never regenerates these files.

| fixture | call that produced it | wire bytes |
|---|---|---:|
| `heavy_snapshot` | `browser_snapshot` on `heavy.html` (21,916 elements): an 8,005-string `refs` array and a 5,000-string `units` array inside one object definition | 135,826 |
| `shared_nested` | `browser_evaluate` returning 300 copies of a tree whose two branches share one leaf object | 8,964 |
| `shared_heavy` | `browser_evaluate` returning 800 objects that all reference one shared object | 69,503 |
| `repeat_ref` | `browser_evaluate` returning 40 objects that all reference one shared array | 3,575 |
| `mutual` | `browser_evaluate` returning `[a, b, a]` where `a.b === b` and `b.a === a` (two definitions that reach each other) | 245 |
| `cycle` | `browser_evaluate` returning an object that contains itself | 182 |
| `diamond` | `browser_evaluate` returning two parents that share one leaf | 232 |
| `deep` | `browser_evaluate` returning a 60-deep chain of objects | 3,513 |
| `array`, `obj`, `leaves`, `numbers`, `strings` | `browser_evaluate` returning a plain array, a plain object, every leaf tag, numbers, and escaped unicode | 185 / 165 / 804 / 93 / 4,118 |

The page fixtures (`tiny.html`, `small.html`, `heavy.html`, `forms.html`) are the
ones in `agent/tests/fixtures/snapshot_labels/`.

`the_wire_tree_is_decoded_without_copying_each_definition` also counts heap
allocations across `heavy_snapshot`, so keep it large enough to carry the ref
tables; `the_wire_decoder_fixtures_cover_shared_and_cyclic_references` asserts
that this set keeps its references, its cycles, and its heavy payload.
