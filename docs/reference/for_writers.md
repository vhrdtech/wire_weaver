---
level: basic
---

# For writers

This page is for people who write or change pages of this book. It describes the front matter, the links, the
includes and the fences that every page uses, and the checks that keep them true. The figure shows where the code,
the outputs and the figures on a page come from.

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/book_sources.svg"
<figcaption>No code, output or figure is pasted into a page: each comes from a file that compiles or is checked, so a
page can't go stale silently.</figcaption>
</figure>

## Writing style

Write for a competent engineer who is new to the topic, as a good technical book does.

- Use full sentences with articles. Keep a sentence under 25 words and a paragraph at two to five sentences.
- Define a term where you first use it, and keep one name for each concept.
- Say why and what before how, and follow a new concept with an example.
- Write in the active voice and the present tense. Address instructions to "you".
- Use a numbered list for steps, bullets for parallel items and a table for a comparison. Reasoning stays in prose.
- Write headings that name what the section answers, such as "Flashing over USB" rather than "Miscellaneous".
- Describe the system as it is. Who decided what, and when, does not belong in a page.

The linter of the repository, `spl`, reports long sentences, long runs of paragraphs and pages that explain a
mechanism without a figure.

## Adding a page

1. Give the page a level in its front matter, and add it to the navigation in `zensical.toml`, in the part of that
   level.
2. Add the terms it defines to `docs/glossary.toml`, and its abbreviations to `docs/abbreviations.toml`.
3. If it shows an example that is not in the book yet, add the example to `docs/examples/catalogue.toml`.
4. Run `just book-check` and `just build-docs`.

## Levels and parts

The badge above a page's title comes from its front matter and is drawn by [`overrides/partials/level.html`]. The
navigation reads as one book in four parts, Introduction, Basic, Advanced and Nomicon, each holding pages of one
level. The Reference, the Articles and the Comparisons follow, outside that order. `just book-check` checks the frame from
`book_checks.toml`:

- A page has a level: `level: basic`, `level: advanced` or `level: nomicon`.
- A page is listed once in the navigation.
- A page sits in the part of its level, so reading on never steps down a level.

## Files, items and terms

A name in the text that matches nothing, or more than one thing, fails the build. A renamed file or item therefore
can't leave a stale link. The forms are:

| What | Written as | The reader gets |
|---|---|---|
| A file | `` [`examples/thermometer/examples/read.rs`] `` | A card with the code on hover, the lines on GitHub on click. |
| A marked section | `` [`examples/thermometer/tests/it/book.rs:gain_bounds`] `` | The same, for the section's lines. |
| A Rust item | `` [`GetResult`] `` | Its signature and docs; its crate must be in `code_refs`' `crates` in `zensical.toml`. |
| A glossary term | `` [[property]] `` | Its short definition, and a link to its entry. |

A path that names no file, such as a folder or a file that a reader creates, stays a code span.

## Code and output

- Outside the Nomicon, a `rust` fence holds only an include of a marked section of a compiled source:
  `// --8<-- [start:NAME]` and `// --8<-- [end:NAME]` in the source, `--8<-- "path/to/file.rs:NAME"` in the fence.
- A Nomicon page may also show a sketch, a fence titled `title="sketch: ..."`.
- A golden test writes what a reader would see when running an example, such as a transcript, bytes or a chart's
  data, into `docs/generated/`. It writes through the `book_outputs` crate, and the page includes the file the same
  way.
  `just book-outputs` writes them again, and a stale one fails `just test`.
- Firmware budgets take minutes, a cross compiler and QEMU, so no test makes them: `just book-budgets` records them
  into `docs/generated/measured/` with the commit they were taken on. Commit the sources first, then run it and read
  the pages that include them, as their prose names numbers.
- A page of another repository (ww_base, ww_stdlib) can include a file of this one, such as an [[API crate]], a `ww`
  transcript or a Python script. It writes the path with the `@book/` prefix:
  `--8<-- "@book/tests/quantities_api/src/lib.rs:rpm"`.
- A transcript of `ww` goes into a `ww` fence, which colours its commands, API trees, numbers, versions and errors
  ([`docs_ext/ww_docs_ext/ww_lexer.py`]). Other shell sessions go into a `console` fence.
- The pages not rewritten yet keep their bare fences, counted in `book_checks.toml`.

## Bit layouts

A Nomicon or Advanced page shows a bit layout in a `bits` fence. Each line holds one field: its kind, its bits
(groups of `0` and `1`), then its label. The site draws every bit in its byte, coloured by kind, with each byte's hex
below. A table of the fields with their bit offsets follows.

A `bytes` line checks the fields: the build fails when they don't make those bytes (MSB first, as `shrink_wrap`
writes them). Take the bytes from a real run, a test or a scratch example as `AGENTS.md` describes, never from the
bits by hand.

````text
```bits
head  0100              n = 4
run   0001 0            `v.prefix` run: `Milli`, end
value 0000110011100100  3300
width 00010             block width 2
delta 10 00 11          +1 0 -2 (zigzag 2 0 3)
pad   00                padding
bytes 42 11 ..
```
````

| Kind | Holds |
|---|---|
| `head` | Counts, field counts, codec headers. |
| `run` | Tag runs. |
| `value` | Full values. |
| `delta` | Residuals and other coded data. |
| `width` | Block widths. |
| `pad` | Padding. |

The label starts at the first word that isn't only `0` and `1`, and it may hold `code`.
[The column layout, bit by bit](../nomicon/series_bits_and_cycles.md#the-column-layout-bit-by-bit) is a worked
example. The fence is
[`docs_ext/ww_docs_ext/bits.py`], with tests in `docs_ext/tests` that `just test` runs, and its colours are
`.ww-bits` in [`docs/stylesheets/vhrd.css`].

## Figures

A chapter has a figure for each mechanism it explains, placed right after the sentence that needs it. Every figure
follows the page's light or dark scheme. It has one look across the book: the same font as the text, the same lines
and the same few colours.

### How a figure gets its colours

A figure is an SVG inlined into the page, not shown as an image. Its elements carry classes from the figure
stylesheet `vz-figures.css`, never a colour or a font. The stylesheet maps each class to a colour of the current
scheme, so switching the page to dark mode redraws every figure in dark colours. For example, a line drawn as
`<path d="M10 20 H90" class="line"/>` is near black on the light page and near white on the dark one.

| Class | Draws |
|---|---|
| `line`, `thin`, `dash` | a line in the text colour, a thinner grey one, and either dashed |
| `accent-line`, `accent` | the line or the text a figure is about, in the book's red |
| `head` (with `line` or `accent-line`) | a filled arrow head in that line's colour |
| `faint`, `hollow`, `ink` | a light background area, a circle with a page-coloured fill, a shape in the text colour |
| `blue`, `green`, `purple`, `amber`, `teal` | a shape filled, a path stroked, or text written in that colour |
| `tint-blue`, `tint-amber`, ... | a pale area of that colour behind text |
| `strong`, `small`, `soft`, `mono` | bold text, smaller text, grey text, code font |

The root element is `<svg class="vz-svg" ... role="img" aria-label="...">`. The label says in words what the figure
shows, for a reader who cannot see it.

### Hand-drawn and generated figures

A figure drawn by hand is an SVG file in `docs/figures/`; `docs/figures/call_path.svg` is the model to copy. A
figure can also be drawn from data, such as a timeline of a test's run or a chart of measured sizes. The test that
makes the data writes it into `docs/generated/`. That test draws with `book_outputs::svg::Svg`, which writes
classes only. A stale generated figure then fails `just test` like a stale transcript.

Logos and icons stay in `docs/assets/`: they keep their own colours in both schemes.

### Placing a figure on a page

A figure goes into a `<figure>` element with the class `vz-figure`, followed by a caption that says what to look at:

```text
<figure class="vz-figure" markdown="0">
;--8<-- "docs/figures/call_path.svg"
<figcaption>One call of <code>set_led(true)</code> and its reply.</figcaption>
</figure>
```

The attribute `markdown="0"` keeps the SVG and the caption as they are; write the caption in HTML, such as `<code>`.

### The check

`just book-check` checks every SVG that a page includes. It fails one that is shown as an image instead of inlined,
that names a colour or a font, or that has no label. A figure that is not redrawn yet is listed under `[figure_waivers]` in
`book_checks.toml`, with the reason. The list only shrinks: a waived figure that passes the check fails it, so its
waiver is removed with the redraw.
