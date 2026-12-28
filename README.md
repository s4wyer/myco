<h1><img src="static/favicon.svg" width="32" height="32" alt=""> myco</h1>

myco is a small, single-user [Mycomarkup](https://mycorrhiza.wiki/help/en/mycomarkup) wiki, heavily inspired by [Mycorrhiza Wiki](https://mycorrhiza.wiki). Your notes live as plain `.myco` files in directories on your filesystem. If myco disappears in ten years, you still have a folder of readable text files.

See [philosophy.md](philosophy.md) for the design notes behind it.

![myco screenshot](.github/screenshot.png)

## How it works

### Writing and editing

Pages are written in Mycomarkup with shortest-path wikilinks, interwiki links, transclusions, and `#tags`. Todo items render as clickable checkboxes you can toggle in place without opening the editor.

The editor itself is plain HTML, with a few quality-of-life extras: you can paste images directly from your clipboard, upload files, and move or rename pages with automatic link rewriting across the wiki. If a page changes on disk while you are editing it, conflict detection stops it before you overwrite anything.

### Finding and tending pages

A sidebar page tree keeps your hierarchy visible alongside full-text search and `#tag` category views. Search supports `"exact phrases"`, `OR`, `-term` negation (including `-tag:`, `-path:`, and `-title:`), and `tag:name`, `path:dir`, and `title:word` filters. For daily notes, `/_/today` opens or creates a dated page (`YYYY-MM-DD`) in your journal directory. When links go stale or attachments get orphaned, `/_/lint` flags them.

### Git (optional)

If your wiki directory is a git repository, myco automatically commits edits, exposes page history and diffs, and can pull/push to a remote after commits or on a background interval.

### Inbox capture

If you set `--inbox-token`, `POST /inbox` appends a timestamped entry to `--inbox-page` (useful for phone shortcuts or browser bookmarklets). Authenticate with `Authorization: Bearer <token>` or `X-Inbox-Token`, and send either `text/plain` or `application/x-www-form-urlencoded` with `title`, `url`, and `text` fields:

```sh
curl -X POST http://127.0.0.1:6926/inbox \
  -H "Authorization: Bearer $MYCO_INBOX_TOKEN" \
  -H "Content-Type: text/plain" \
  --data-binary "Note to self: rewrite this wiki in C"
```


For desktop browsers, [myco-extension](https://github.com/s4wyer/myco-extension) clips pages, selections, full articles, or picked elements as Mycomarkup and sends them to your inbox, today's daily note, or a new page. It also adds address-bar shortcuts for searching and jumping straight to wiki pages.

For iOS, there is a ready-made [Send to myco](https://www.icloud.com/shortcuts/45266ee5a9f54e9fad0d4e2766b019a5) shortcut that works from the Share Sheet or Home Screen: open the link, tap "Add Shortcut", long-press the shortcut -> Edit -> Edit, and follow the comment at the top to fill in your wiki URL and token.

## myco vs. Mycorrhiza

Mycorrhiza is great, and if you are building a public digital garden, a team wiki, or a community site, you should use it. It gives you multi-user accounts with role-based permissions, built-in RSS/Atom/JSON feeds, Open Graph previews, localization, and the mature reference implementation of Mycomarkup.

I wrote myco because I wanted a smaller, private wiki strictly for my own desk:

- Private single-password hosting with revocable per-page share links and `POST /inbox` capture
- Personal workflow tools out of the box: in-place todo checkboxes, daily notes, link/attachment linting, shortest-path wikilinks, and a sidebar page tree
- Automatic remote git pull/push sync, or zero git dependency
- Minimal idle footprint: a single OS thread, pages read from disk on demand, and no GC runtime. Roughly 3MB idle RAM on my machine, and the homepage renders in 0.3ms while running the server on my laptop. 

## What myco will never have

- A database. Your filesystem already is one.
- A graph view. They look cool in screenshots and nobody actually uses them to find a note.
- An AI assistant. Write your own notes.
- Multi-user accounts, plugins, or a sync subscription. If you need a team wiki, use Mycorrhiza.

## Wiki layout

```text
wiki/
├── index.myco                # /
├── books.myco                # /books
├── journal/
│   └── 2026-12-23.myco       # /journal/2026-12-23
└── recipes/
    ├── sourdough.myco        # /recipes/sourdough
    └── crumb.jpg             # /recipes/crumb.jpg
```

Any page can have child pages in a sibling directory of the same name (`books.myco` + `books/`). A media file whose stem matches a page path (like `photos/sunset.jpg` at `/photos/sunset`) renders inline.

Optional dotfiles in the wiki root configure interwiki prefixes (`.myco-interwiki`, editable at `/_/interwiki`) and top bar links (`.myco-topbar`, editable at `/_/topbar`). Share records and signing keys (`.myco-shares`, `.myco-secret`) live in the wiki root as well and are excluded from git commits.

## Building and running

You need a Rust toolchain to build myco, and a computer from the last fifteen years to run it. A browser made after 1999 is recommended. git in PATH is optional.

```sh
cargo build --release
./target/release/myco --dir ./wiki --addr 127.0.0.1:6926
```

Pointing myco at an empty directory creates a starter `index.myco` on startup. To turn on git history and sync:

```sh
git -C ./wiki init
```

The Makefile wraps the usual tasks (`make run`, `make test`, `make lint`, and `make install` to `/usr/local/bin/myco`) with `PREFIX`, `DIR`, `ADDR`, and `ARGS` overrides.

## Flags and environment variables

Every option can be passed as a CLI flag or set via environment variable, with flags taking precedence. Run `myco --help` for usage.

| Flag | Env var | Default | Description |
|---|---|---|---|
| `-d, --dir <PATH>` | `MYCO_DIR` | `./wiki` | Wiki data directory |
| `-a, --addr <HOST:PORT>` | `MYCO_ADDR` | `127.0.0.1:6926` | Address and port to bind |
| `-p, --password <PASS>` | `MYCO_PASSWORD` | - | Single password for login (90-day `HttpOnly` cookie) |
| `--inbox-token <TOKEN>` | `MYCO_INBOX_TOKEN` | - | Bearer token for `POST /inbox` (bypasses cookie auth, enables CORS) |
| `--inbox-page <PATH>` | `MYCO_INBOX_PAGE` | `inbox` | Target page for `POST /inbox` |
| `--max-upload-mb <MB>` | `MYCO_MAX_UPLOAD_MB` | `50` | Maximum upload size in MB (min `1`) |
| `--journal-dir <DIR>` | `MYCO_JOURNAL_DIR` | `journal` | Directory for `/_/today` daily notes (`YYYY-MM-DD`) |
| `--git-remote <NAME>` | `MYCO_GIT_REMOTE` | - | Git remote to pull/push after commits |
| `--git-sync-interval <SECS>` | `MYCO_GIT_SYNC_INTERVAL` | `0` | Periodic background git sync interval in seconds (`0` disables) |
| `--secure-cookie` | `MYCO_SECURE_COOKIE` | off | Always set `Secure` on auth cookies (`1` or `true` in env) |
| `-h, --help` | - | - | You'll never guess |

Behind a reverse proxy, forward `Host` and `X-Forwarded-Proto: https` (which enables `Secure` cookies automatically) and set the proxy's body size limit to at least `--max-upload-mb`.

## FAQ

> Why not Obsidian / Notion / Logseq?

I wanted something I could open in a browser on any machine, self-host on any computer, and read with cat when my programming fails.

> Why Rust instead of Go/C/Hare?

Because I like Rust, and one garbage collector per wiki is plenty.

> Why port 6926?

Spell MYCO on a phone keypad.

## Migrating away from myco

1. Stop the server.
2. Delete the binary.
3. Keep your folder of .myco files.

## License

AGPL-3.0-or-later. See [LICENSE](LICENSE).
