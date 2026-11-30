# ww_book changelog

## Unreleased

### ⚠️ Breaking

- The copied feature trackers are gone: `features`, `features_page` and `book` of a source, `TRACKER_PAGE`, `Located::tracker` and `Repository::files`; remove them from `book_sources.toml` (DOC-17).
- `ww-book check` and `check` are gone: the kit's `vz check` checks the book's frame over the assembled pages (`just book-check`) (DOC-21).

### 🚀 Features

- A page copied from another repository includes a file of the book's own with the `@book/` prefix (`BOOK_PREFIX`): code and golden outputs that need the API, `ww` or Python (DOC-20).
- `check` counts a generated file a source page includes with the `@book/` prefix as included (DOC-20).
- `assemble` copies the figures of a source's `docs/assets/` (SVG, PNG) beside its pages, so a copied page shows its own figures (DOC-17).
- `write_sources_file` marks a package's source `pinned = true`: `Cargo.lock` pins its commit, so `vz check` holds its pages' waived fence counts (DOC-21).
- `ww-book assemble` writes `target/vz/sources.toml` (`write_sources_file`, `Repository::url`/`commit`): the repositories and pages it copied, so code links on copied pages resolve against their repositories (DOC-13).
- A tracker's links to files of its repository that are not pages point to them on the web at the locked commit (`Located::repository`).
- A source's `book` names its own book: its pages are not copied, only its tracker, whose links point into that book (DOC-12).
- `book_sources.toml` takes a git source (`git`, `branch`): pages from a checkout of the branch, fetched by `ww-book assemble`, which prints the commit.
- `features_page` names a source's tracker page under `into` (`features.md` by default), for two sources sharing one directory.
- `ww-book assemble` copies the files a page includes (`--8<-- "path"`, relative to its repository root) to `target/ww_book/snippets/<name>/` and points the include there.

### 🐛 Fixes

- `assemble` removes the pages of a source no longer in `book_sources.toml`, and its directory once empty (DOC-17).
- `ww-book assemble` runs at the same time wait for each other on a shared checkout instead of failing.
