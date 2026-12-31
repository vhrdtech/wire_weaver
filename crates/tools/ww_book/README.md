# ww_book

Assembles the WireWeaver book. Pages live with their code: a repository the framework takes by git (shrink_wrap,
ww_base and ww_stdlib) keeps its pages in its own `docs/`. `book_sources.toml` at the repository root lists those
repositories; `ww-book assemble` (`just book-assemble`, run by `just build-docs` and `just serve-docs`) copies each
one's pages into `docs/`, from the checkout `Cargo.lock` pins or from a checkout of the branch the file names, so the
book reads as one. The copies are not in git: each target directory gets a `.gitignore` naming them.
