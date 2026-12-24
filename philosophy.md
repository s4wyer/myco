# Philosophy

myco is a personal wiki built around [Mycomarkup](https://mycorrhiza.wiki/help/en/mycomarkup) and heavily inspired by [Mycorrhiza](https://mycorrhiza.wiki). These are the constraints I try to hold it to.

## Plain files

A wiki should still make sense if the server stops existing. Pages are ordinary `.myco` files in ordinary folders, mapped 1:1 to URLs (`/a/b` is `a/b.myco`, `/` is `index.myco`). There is no database, no frontmatter, and no opaque index. Editing files directly with a text editor or syncing them with git just works.

## Server-rendered HTML

Pages are rendered on the server using compile-time templates. Reading, searching, editing, and toggling todos all work with JavaScript disabled. The small amount of vanilla JS is only for things HTML cannot do cleanly on its own: clipboard image paste, drag-and-drop uploads, draft recovery, keyboard shortcuts, and avoiding a full page reload on todo toggles.

## Low footprint

A personal wiki spends almost all of its time sitting idle, so it should barely show up in `ps`. myco runs on a single OS thread, keeps idle RSS around 3 MB, and reads `.myco` files from disk on request rather than caching page contents in memory. Dependencies stay small and there is no `unsafe` code.

## Quiet interface

The UI borrows Mycorrhiza's flat, dark layout: no drop shadows, rounded SaaS cards, or explanatory prose where a label suffices. Native HTML elements (`<details>`, `<form>`, `<dialog>`) are preferred over custom widgets.

## Private and self-contained

The wiki is meant for one person. Auth is an optional single password, with two small escape hatches: revocable read-only share links for individual pages (with per-page media isolation) and a token-protected `/inbox` endpoint for quick capture. Basic maintenance tools (broken links, orphans, unused attachments, git history) are built in so the wiki stays tidy without external scripts.
