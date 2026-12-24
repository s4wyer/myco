pub const DEFAULT_HOME_MYCO: &str = r#"= myco

Filesystem-backed Mycomarkup wiki (1:1 `.myco` files). #myco

== Pages
* `/a/b/c` -> `a/b/c.myco` (parents auto-created, subpages auto-listed)
* Stem-matching media (`photos/cat.jpg` at `/photos/cat`) -> media hypha
* Inline `#tags` -> category index

== Markup
* **bold**, //italic//, `code`, ++mark++, ~~strike~~, __underline__, ^^sup^^, ,,sub,,
* Links: `[[page]]` (shortest-path), `[[path/page|label]]`, `[[prefix>target]]` (interwiki: `lobsters>`, `lob>`, `lobt>`, `gh>`, `wp>`, `crates>`, `mdn>`, `arch>`, `rfc>`, ...)
* Launchpad: `=> target | label | note`
* Transclusion: `<= page[#section] | overview|full|text|description|attachment|link|blend|no-title`
* Media: `img [grid|side] { file | W*H { caption } }` (image, audio, video, PDF)
* Lists (`* `, `*. `), clickable todos (`*x `, `*v `), quotes (`>`), tables (`table { ... }`), fences (```` ``` ````)

== Editing, sharing & git
* Plain text editor, local draft recovery, conflict detection, paste images, attach files
* Move/rename: optional subpage move, attachment migration, link rewrite
* Read-only share links (Manage -> Share, revoke at `/_/shared`)
* Auto-commit, global & per-page history (diff, rendered, raw, restore), remote pull/push sync (`--git-remote`)
* Shortcuts: press `?`

table { Routes
! Route ! Purpose
| `/_/today` | Daily note
| `/inbox` | Capture (`POST /inbox` + token)
| `/_/categories` | `#tags` index
| `/_/history` | Wiki-wide git log
| `/_/recent` | Recently modified
| `/_/all` | All pages
| `/_/lint` | Broken links, orphans, unused files
| `/_/shared` | Manage read-only share links
| `/_/interwiki` | Interwiki prefixes
| `/_/sync` | Git remote pull/push
| `/_/topbar` | Top bar links
| `/_/search` | Full-text search
| `/_/random` | Random page
}

*v Plain `.myco` files
*x Replace this page with your own notes
"#;
