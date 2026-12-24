use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

use myco::auth::AuthConfig;
use myco::categories;
use myco::git::GitAutoCommit;
use myco::handlers::AppState;
use myco::index::PageIndex;
use myco::interwiki::InterwikiTable;
use myco::mycomarkup::{
    self, RefKind, RenderOptions, RenderedPage, extract_refs, html, parser, toggle_todo_in_source,
};
use myco::wiki::{PageMedia, Wiki};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn render_mem(
    src: &str,
    pages: &[String],
    current: &str,
    docs: &[(&str, &str)],
    interactive_todos: bool,
) -> RenderedPage {
    render_mem_full(
        src,
        pages,
        current,
        docs,
        &[],
        &InterwikiTable::default(),
        interactive_todos,
        false,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_mem_full(
    src: &str,
    pages: &[String],
    current: &str,
    docs: &[(&str, &str)],
    media: &[(&str, PageMedia)],
    iw: &InterwikiTable,
    interactive_todos: bool,
    hide_internal_links: bool,
    shared_asset_prefix: Option<&str>,
) -> RenderedPage {
    let mut visited = vec![current.to_string()];
    let toggle_url = if interactive_todos {
        Some("/_/toggle-todo/test")
    } else {
        None
    };
    html::render_internal(
        src,
        pages,
        current,
        &|p| {
            docs.iter()
                .find(|(k, _)| *k == p)
                .map(|(_, v)| (*v).to_string())
        },
        &|p| media.iter().find(|(k, _)| *k == p).map(|(_, m)| m.clone()),
        &|p| {
            p.ends_with(".png")
                || p.ends_with(".jpg")
                || p.ends_with(".mp4")
                || p.ends_with(".mp3")
                || p.ends_with(".pdf")
        },
        RenderOptions {
            interwiki: iw,
            interactive_todos,
            todo_toggle_url: toggle_url,
            shared_asset_prefix,
            hide_internal_links,
        },
        0,
        &mut visited,
    )
}

fn assert_balanced_html(html: &str) {
    const VOID_TAGS: &[&str] = &["br", "hr", "img", "input", "meta", "link", "source"];

    let bytes = html.as_bytes();
    let mut i = 0usize;
    let mut stack: Vec<String> = Vec::new();

    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        assert!(i < bytes.len(), "Dangling '<' at EOF in HTML: {html}");

        let closing = if bytes[i] == b'/' {
            i += 1;
            true
        } else {
            false
        };

        let name_start = i;
        while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-') {
            i += 1;
        }
        let tag_name = html[name_start..i].to_ascii_lowercase();
        assert!(
            !tag_name.is_empty(),
            "Empty/raw HTML tag at byte {start}: {:?}",
            &html[start..(start + 40).min(html.len())]
        );

        let mut in_quote: Option<u8> = None;
        let mut found_gt = false;
        while i < bytes.len() {
            let b = bytes[i];
            if let Some(q) = in_quote {
                if b == q {
                    in_quote = None;
                }
            } else {
                match b {
                    b'"' | b'\'' => in_quote = Some(b),
                    b'>' => {
                        found_gt = true;
                        i += 1;
                        break;
                    }
                    b'<' => panic!(
                        "Unescaped '<' inside HTML tag <{tag_name}> at byte {i}: {:?}",
                        &html[start..(i + 20).min(html.len())]
                    ),
                    _ => {}
                }
            }
            i += 1;
        }
        assert!(
            found_gt && in_quote.is_none(),
            "Unclosed tag or attribute quote for <{tag_name}> at byte {start}"
        );

        if closing {
            let popped = stack.pop().unwrap_or_else(|| {
                panic!("Unexpected closing </{tag_name}> with empty stack in HTML:\n{html}")
            });
            assert_eq!(
                popped, tag_name,
                "Mismatched HTML closing tag: opened <{popped}>, closed </{tag_name}> in:\n{html}"
            );
        } else if !VOID_TAGS.contains(&tag_name.as_str()) {
            stack.push(tag_name);
        }
    }

    assert!(
        stack.is_empty(),
        "Unclosed HTML tags at EOF: {stack:?}\nHTML:\n{html}"
    );
}

fn assert_no_xss(html: &str) {
    let bytes = html.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'/' {
            while i < bytes.len() && bytes[i] != b'>' {
                i += 1;
            }
            i += 1;
            continue;
        }

        let name_start = i;
        while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-') {
            i += 1;
        }
        let tag = html[name_start..i].to_ascii_lowercase();
        assert!(
            !matches!(
                tag.as_str(),
                "script" | "iframe" | "svg" | "embed" | "style" | "math"
            ),
            "XSS violation: dangerous HTML tag <{tag}> emitted at byte {start}:\n{html}"
        );

        while i < bytes.len() {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() || bytes[i] == b'>' {
                i += 1;
                break;
            }
            if bytes[i] == b'/' {
                i += 1;
                continue;
            }

            let attr_start = i;
            while i < bytes.len()
                && !bytes[i].is_ascii_whitespace()
                && bytes[i] != b'='
                && bytes[i] != b'>'
            {
                i += 1;
            }
            let attr_name = html[attr_start..i].to_ascii_lowercase();
            assert!(
                !attr_name.starts_with("on"),
                "XSS violation: event handler attribute `{attr_name}` on <{tag}>:\n{html}"
            );

            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'=' {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                let val = if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                    let q = bytes[i];
                    i += 1;
                    let vs = i;
                    while i < bytes.len() && bytes[i] != q {
                        i += 1;
                    }
                    let s = &html[vs..i];
                    if i < bytes.len() {
                        i += 1;
                    }
                    s
                } else {
                    let vs = i;
                    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                        i += 1;
                    }
                    &html[vs..i]
                };

                if matches!(attr_name.as_str(), "href" | "src" | "action" | "data") {
                    let norm: String = val
                        .chars()
                        .filter(|c| !c.is_control() && !c.is_whitespace())
                        .collect::<String>()
                        .to_ascii_lowercase();
                    for bad in ["javascript:", "vbscript:", "data:"] {
                        assert!(
                            !norm.starts_with(bad),
                            "XSS violation: dangerous URL `{val}` in {attr_name} on <{tag}>:\n{html}"
                        );
                    }
                }
            }
        }
    }
}

fn assert_valid_ref_spans(src: &str, refs: &[mycomarkup::LinkRef]) {
    for r in refs {
        assert!(
            r.target_span.start <= r.target_span.end && r.target_span.end <= src.len(),
            "Out-of-bounds ref span {:?} for len {}",
            r.target_span,
            src.len()
        );
        assert!(
            src.is_char_boundary(r.target_span.start) && src.is_char_boundary(r.target_span.end),
            "Ref span {:?} not on UTF-8 char boundary",
            r.target_span
        );
        assert_eq!(
            &src[r.target_span.clone()],
            r.target,
            "Ref span text mismatch for {:?}",
            r
        );
    }
}

#[test]
fn part1_normal_usage_of_every_feature() {
    let pages = vec![
        "".to_string(),
        "projects/wiki/ideas".to_string(),
        "notes/guide".to_string(),
    ];
    let docs = [(
        "notes/guide",
        "Guide intro paragraph.\n\n= Setup\n\nInstall `myco` and run it.\n\n= Usage\n\nWrite `.myco` files.\n",
    )];

    let src = concat!(
        "= Main Title\n",
        "== Section Two\n",
        "=== Subsection Three\n",
        "==== Detail Four\n\n",
        "First line of paragraph.\n",
        "Second line with soft break.\n\n",
        "Inline styles: **bold**, //italic//, `code`, ++mark++, ~~strike~~, __under__, ^^sup^^, ,,sub,,.\n",
        "Links: [[ideas|Wiki Ideas]], [[index|Home]], [[#section-two|Anchor]], [[gh>rust-lang/rust|Rust]], [[lobsters>t/rust]], https://mycorrhiza.wiki.\n",
        "Tags: #rust #mycomarkup\n\n",
        "* Unordered one\n",
        "** Nested unordered\n",
        "* {\n",
        "Multiline paragraph one.\n\n",
        "Multiline paragraph two.\n",
        "}\n\n",
        "*. Ordered one\n",
        "*. Ordered two\n\n",
        "*x Open todo\n",
        "*v Done todo\n\n",
        "=> ideas | **Ideas** | Project notes with `code`\n",
        "=> https://example.org | Example\n\n",
        "> A wise quote.\n",
        ">\n",
        "> > Nested quote.\n\n",
        "```rust\n",
        "fn add(a: i32, b: i32) -> i32 { a + b }\n",
        "```\n\n",
        "----\n\n",
        "table { Feature Matrix\n",
        "! Name ! Notes\n",
        "| Bold | **works**\n",
        "|| Full width row\n",
        "}\n\n",
        "<= notes/guide | overview\n",
        "<= notes/guide#setup | full no-title\n",
        "<= notes/guide | link\n\n",
        "img grid {\n",
        "  photo.png | 320*180 { A //nice// photo }\n",
        "  demo.mp4 { Video }\n",
        "  song.mp3 { Audio }\n",
        "  spec.pdf { PDF }\n",
        "}\n",
    );

    let rendered = render_mem(src, &pages, "", &docs, true);
    assert_balanced_html(&rendered.html);
    assert_no_xss(&rendered.html);

    assert_eq!(rendered.toc.len(), 4);
    assert_eq!(rendered.toc[0].level, 2);
    assert_eq!(rendered.toc[0].id, "main-title");
    assert_eq!(rendered.toc[1].level, 3);
    assert_eq!(rendered.toc[2].level, 4);
    assert_eq!(rendered.toc[3].level, 5);
    assert!(rendered.html.contains("<h2 id=\"main-title\">Main Title"));
    assert!(rendered.html.contains("<h5 id=\"detail-four\">Detail Four"));

    assert!(
        rendered
            .html
            .contains("<p>First line of paragraph.<br>\nSecond line with soft break.</p>")
    );

    for expected in [
        "<strong>bold</strong>",
        "<em>italic</em>",
        "<code>code</code>",
        "<mark>mark</mark>",
        "<s>strike</s>",
        "<u>under</u>",
        "<sup>sup</sup>",
        "<sub>sub</sub>",
    ] {
        assert!(rendered.html.contains(expected), "missing {expected}");
    }

    assert!(rendered.html.contains("href=\"/projects/wiki/ideas\""));
    assert!(rendered.html.contains("href=\"/\""));
    assert!(rendered.html.contains("href=\"/#section-two\""));
    assert!(rendered.html.contains("href=\"https://github.com/rust-lang/rust\""));
    assert!(rendered.html.contains("href=\"https://lobste.rs/t/rust\""));
    assert!(rendered.html.contains("href=\"https://mycorrhiza.wiki\""));
    assert!(rendered.html.contains("href=\"/_/categories/rust\""));
    assert!(rendered.html.contains("href=\"/_/categories/mycomarkup\""));
    assert_eq!(categories::extract_tags(src), vec!["mycomarkup", "rust"]);

    assert!(rendered.html.contains("<ul>"));
    assert!(rendered.html.contains("<ol>"));
    assert!(rendered.html.contains("<p>Multiline paragraph one.</p>\n<p>Multiline paragraph two.</p>"));
    assert!(rendered.html.contains("aria-checked=\"false\""));
    assert!(rendered.html.contains("aria-checked=\"true\""));
    assert!(toggle_todo_in_source(src, 0).unwrap().contains("*v Open todo"));
    assert!(toggle_todo_in_source(src, 1).unwrap().contains("*x Done todo"));
    assert!(toggle_todo_in_source(src, 2).is_none());

    assert!(rendered.html.contains("class=\"launchpad\""));
    assert!(rendered.html.contains("<strong>Ideas</strong>"));
    assert!(rendered.html.contains("class=\"rocket-desc\""));
    assert!(rendered.html.contains("<blockquote>\n<p>A wise quote.</p>\n<blockquote>"));
    assert!(rendered.html.contains("<code class=\"language-rust\">"));
    assert!(rendered.html.contains("<hr>"));
    assert!(rendered.html.contains("<caption>Feature Matrix</caption>"));
    assert!(rendered.html.contains("<td colspan=\"2\">"));

    assert!(rendered.html.contains("Guide intro paragraph."));
    assert!(rendered.html.contains("Install <code>myco</code> and run it."));
    assert!(!rendered.html.contains("Write <code>.myco</code> files."));
    assert!(rendered.html.contains("transclusion-link-only"));

    assert!(rendered.html.contains("img-gallery_layout-grid"));
    assert!(rendered.html.contains(
        "<img src=\"/photo.png\" alt=\"photo.png\" loading=\"lazy\" decoding=\"async\" width=\"320\" height=\"180\">"
    ));
    assert!(rendered.html.contains("<video controls preload=\"metadata\" src=\"/demo.mp4\"></video>"));
    assert!(rendered.html.contains("<audio controls preload=\"metadata\" src=\"/song.mp3\"></audio>"));
    assert!(rendered.html.contains("<object data=\"/spec.pdf\" type=\"application/pdf\""));

    let refs = extract_refs(src);
    assert_valid_ref_spans(src, &refs);
}

#[test]
fn torture_live_wiki_document_renders_cleanly_over_http_and_passes_all_invariants() {
    let wiki_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("wiki");
    let torture_src = fs::read_to_string(wiki_dir.join("torture-test.myco"))
        .expect("wiki/torture-test.myco must exist");
    let index_src = fs::read_to_string(wiki_dir.join("index.myco")).unwrap_or_default();
    let testing_src = fs::read_to_string(wiki_dir.join("testing.myco")).unwrap_or_default();

    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = std::env::temp_dir().join(format!("myco-torture-http-{}-{seq}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    fs::write(tmp.join("index.myco"), &index_src).unwrap();
    fs::write(tmp.join("testing.myco"), &testing_src).unwrap();
    fs::write(tmp.join("torture-test.myco"), &torture_src).unwrap();

    let wiki = Wiki::open(&tmp, 5 * 1024 * 1024).unwrap();
    let iw = InterwikiTable::default();
    let all_pages = vec![
        "".to_string(),
        "testing".to_string(),
        "torture-test".to_string(),
    ];

    let rendered = mycomarkup::render_with_wiki(&torture_src, &wiki, &all_pages, "torture-test", &iw);
    assert_balanced_html(&rendered.html);
    assert_no_xss(&rendered.html);

    assert!(rendered.html.contains("Part 1: Normal Feature Showcase"));
    assert!(rendered.html.contains("Part 2: THE TORTURE TEST"));
    assert!(rendered.html.contains("id=\"duplicate-heading\""));
    assert!(rendered.html.contains("id=\"duplicate-heading-2\""));
    assert!(rendered.html.contains("id=\"duplicate-heading-3\""));
    assert!(rendered.html.contains("Circular transclusion"));
    assert!(rendered.html.contains("Missing transclusion target"));
    assert!(rendered.html.contains("Cannot transclude URL"));
    assert!(rendered.html.contains("Cannot transclude interwiki"));
    assert!(rendered.html.contains("wikilink_failed-interwiki"));
    assert!(rendered.html.contains("Nested Inner Table"));
    assert!(rendered.html.contains("<code>a | b</code>"));
    assert!(rendered.html.contains("<code>}</code>"));
    assert!(rendered.html.contains("    if True:\n        return \"indentation preserved!\""));

    let rendered_interactive_todos = rendered.html.matches("class=\"todo-toggle-form\"").count();
    assert!(
        rendered_interactive_todos >= 8,
        "expected at least 8 interactive todos in torture-test.myco, got {rendered_interactive_todos}"
    );
    let mut toggled_src = torture_src.clone();
    for idx in 0..rendered_interactive_todos {
        toggled_src = toggle_todo_in_source(&toggled_src, idx)
            .unwrap_or_else(|| panic!("toggle_todo_in_source failed at idx {idx}"));
    }
    assert!(
        toggle_todo_in_source(&toggled_src, rendered_interactive_todos).is_none(),
        "toggle_todo_in_source found MORE todos than rendered interactive todo forms!"
    );
    for idx in 0..rendered_interactive_todos {
        toggled_src = toggle_todo_in_source(&toggled_src, idx).unwrap();
    }
    assert_eq!(toggled_src, torture_src, "double-toggle roundtrip failed!");

    let refs = extract_refs(&torture_src);
    assert_valid_ref_spans(&torture_src, &refs);
    assert!(!refs.iter().any(|r| r.target == "fake-link-in-code"));
    assert!(!refs.iter().any(|r| r.target == "fake-rocket"));
    assert!(!refs.iter().any(|r| r.target == "fake.png"));

    let tags = categories::extract_tags(&torture_src);
    assert!(tags.contains(&"torture-test".to_string()));
    assert!(tags.contains(&"mycomarkup".to_string()));
    assert!(tags.contains(&"in-parens".to_string()));
    assert!(!tags.contains(&"fake-tag-in-code".to_string()));
    assert!(!tags.contains(&"not-a-tag".to_string()));
    assert!(!tags.contains(&"escaped-tag".to_string()));
    assert!(!tags.contains(&"code-tag".to_string()));
    assert!(!tags.contains(&"123digits".to_string()));

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let state = AppState {
            wiki,
            index: PageIndex::new(),
            git: GitAutoCommit::detect(&tmp),
            auth: AuthConfig::new(None, false),
            journal_dir: "journal".to_string(),
            inbox_page: "inbox".to_string(),
        };
        let app = myco::build_router(state);
        let req = Request::builder()
            .uri("/torture-test")
            .body(Body::empty())
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = String::from_utf8_lossy(
            &resp.into_body().collect().await.unwrap().to_bytes(),
        )
        .into_owned();
        assert!(body.contains("Part 2: THE TORTURE TEST"));
        let art_start = body.find("<article").expect("<article> present in HTTP response");
        let art_end = body[art_start..]
            .find("</article>")
            .map(|rel| art_start + rel + "</article>".len())
            .expect("</article> present in HTTP response");
        let article_html = &body[art_start..art_end];
        assert_balanced_html(article_html);
        assert_no_xss(article_html);
    });

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn torture_inline_style_combinatorics_and_interleaving() {
    let cases = [
        "**//++~~__^^,,DEEP,,^^__~~++//**",
        "**bold //both** italic//",
        "**a ~~b ++c //d __e** f~~ g++ h// i__",
        "**bold //italic ++mark ~~strike\nplain line two",
        "**** ////// ~~~~ ____ ++++ ^^^^ ,,,,",
        "***triple*** ****quad**** *****penta*****",
        "**https://example.com/bold** //https://example.com/italic// ~~https://example.com/strike~~ __https://example.com/under__ ++https://example.com/mark++",
        "**https://example.com/end.** and //https://example.com/q?//!",
    ];

    for src in cases {
        let res = render_mem(src, &[], "", &[], false);
        assert_balanced_html(&res.html);
        assert_no_xss(&res.html);
    }

    let cross = render_mem("**bold //both** italic//", &[], "", &[], false);
    assert_eq!(
        cross.html.trim(),
        "<p><strong>bold <em>both</em></strong><em> italic</em></p>"
    );

    let bleed = render_mem("**unclosed\nplain", &[], "", &[], false);
    assert_eq!(
        bleed.html.trim(),
        "<p><strong>unclosed</strong><br>\nplain</p>"
    );

    let styled_urls = render_mem(
        "**https://example.com/bold** //https://example.com/it//",
        &[],
        "",
        &[],
        false,
    );
    assert!(
        styled_urls
            .html
            .contains("<strong><a href=\"https://example.com/bold\""),
        "bold URL broken: {}",
        styled_urls.html
    );
    assert!(
        styled_urls
            .html
            .contains("<em><a href=\"https://example.com/it\""),
        "italic URL broken: {}",
        styled_urls.html
    );
}

#[test]
fn torture_backslash_escape_gauntlet() {
    let src = concat!(
        r"\**no-bold\** \//no-italic\// \`no-code\` \[[no-link]] \#no-tag \++no-mark\++ \~~no-strike\~~ \__no-u\__ \^^no-sup\^^ \,,no-sub\,,",
        "\n",
        r"\\**yes-bold** \\\**no-bold2\** \\\\**yes-bold2**",
        "\n",
        r"trailing backslash \",
        "\n",
        r"[[target|a \| b \]\] c]]",
        "\n",
        r"\🦀 \日",
        "\n\n",
        "* literal \\{braces\\} stay inline\n",
    );

    let res = render_mem(src, &["target".to_string()], "", &[], false);
    assert_balanced_html(&res.html);
    assert_no_xss(&res.html);

    assert!(!res.html.contains("<strong>no-bold"));
    assert!(!res.html.contains("<em>no-italic"));
    assert!(!res.html.contains("<code>no-code"));
    assert!(!res.html.contains("class=\"tag-link\""));
    assert!(res.html.contains(r"\<strong>yes-bold</strong>"));
    assert!(res.html.contains(r"\\<strong>yes-bold2</strong>"));
    assert!(res.html.contains("trailing backslash \\"));
    assert!(res.html.contains(">a | b ]] c</a>"));
    assert!(res.html.contains("🦀 日"));
    assert!(res.html.contains("<li class=\"item_unordered\"><p>literal {braces} stay inline</p>\n</li>"));

    let refs = extract_refs(src);
    assert_valid_ref_spans(src, &refs);
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].target, "target");
}

#[test]
fn torture_code_spans_and_fences_suppress_everything() {
    let src = concat!(
        "Inline: `**bold** //it// [[link]] #tag https://example.com <b>raw</b>`\n",
        "Empty: `` and adj: `a``b`\n",
        "Unclosed: `raw **to** [[eol]] #nope\n\n",
        "```myco\n",
        "= Fake Heading\n",
        "*x Fake todo\n",
        "=> fake | label\n",
        "<= fake | full\n",
        "#fake-tag\n",
        "[[fake-link]]\n",
        "</code></pre><script>alert(1)</script>\n",
        "```\n\n",
        "> ```python\n",
        "> def f():\n",
        ">     return 42\n",
        "> ```\n\n",
        "```unclosed\n",
        "runs to EOF with **stars** and [[links]]",
    );

    let res = render_mem(src, &[], "", &[], true);
    assert_balanced_html(&res.html);
    assert_no_xss(&res.html);

    assert!(res.toc.is_empty(), "Fake heading inside code leaked into TOC!");
    assert!(!res.html.contains("todo-toggle-form"), "Fake todo inside code became interactive!");
    assert!(!res.html.contains("class=\"launchpad\""));
    assert!(!res.html.contains("class=\"transclusion\""));
    assert!(!res.html.contains("class=\"tag-link\""));
    assert!(res.html.contains("def f():\n    return 42"), "Indentation inside quoted code block was lost!");
    assert!(res.html.contains("runs to EOF with **stars** and [[links]]"));

    assert!(extract_refs(src).is_empty());
    assert!(categories::extract_tags(src).is_empty());
    assert!(toggle_todo_in_source(src, 0).is_none());
}

#[test]
fn torture_tables_inception_code_pipes_braces_and_nesting() {
    let pages = vec!["home".to_string()];
    let src = concat!(
        "table { Pipe & Inception Table\n",
        "! H1 !! H2+3 ! H4\n",
        "| `a | b` | `x ! y` | `{not-multi}` | `}`\n",
        "| [[home|Pipe | In | Link]] | [[home|Brace } In Link]] | esc \\| pipe | bs \\\\| fourth\n",
        "! MixH | MixD !! MixH2\n",
        "| {\n",
        "== Cell Heading\n\n",
        "* Cell item\n",
        "*x Table todo (must be disabled)\n",
        "} ||| {\n",
        "table { Level 2 Table\n",
        "! L2A ! L2B\n",
        "| ok | {\n",
        "table { Level 3 Table\n",
        "! L3\n",
        "| deep `|` cell\n",
        "}\n",
        "}\n",
        "}\n",
        "}\n",
        "}\n\n",
        "table { Empty Single Line }\n\n",
        "table {\n",
        "| unclosed table to EOF",
    );

    let res = render_mem(src, &pages, "", &[], true);
    assert_balanced_html(&res.html);
    assert_no_xss(&res.html);

    assert!(res.html.contains("<td><p><code>a | b</code></p>\n</td>"));
    assert!(res.html.contains("<td><p><code>x ! y</code></p>\n</td>"));
    assert!(res.html.contains("<td><p><code>{not-multi}</code></p>\n</td>"));
    assert!(res.html.contains("<td><p><code>}</code></p>\n</td>"));

    assert!(res.html.contains(">Pipe | In | Link</a>"));
    assert!(res.html.contains(">Brace } In Link</a>"));
    assert!(res.html.contains("<td><p>esc | pipe</p>\n</td>"));
    assert!(res.html.contains("<td><p>bs \\</p>\n</td><td><p>fourth</p>\n</td>"));

    assert!(res.html.contains("<th colspan=\"2\">"));
    assert!(res.html.contains("<td colspan=\"3\">"));
    assert!(res.html.contains("<caption>Level 2 Table</caption>"));
    assert!(res.html.contains("<caption>Level 3 Table</caption>"));
    assert!(res.html.contains("deep <code>|</code> cell"));
    assert!(res.html.contains("<caption>Empty Single Line</caption>"));
    assert!(res.html.contains("unclosed table to EOF"));

    assert!(!res.html.contains("todo-toggle-form"));
    assert!(res.html.contains("<input type=\"checkbox\" disabled>"));
    assert!(toggle_todo_in_source(src, 0).is_none());
}

#[test]
fn torture_lists_deep_nesting_multiline_sublists_and_todo_parity() {
    let src = concat!(
        "* L1\n",
        "** L2\n",
        "***. L3 ordered\n",
        "****v L4 done\n",
        "*****x L5 open\n",
        "****** L6\n",
        "******* L7\n",
        "******** L8\n\n",
        "* Parent\n",
        "** {\n",
        "Child para 1.\n\n",
        "Child para 2.\n",
        "}\n",
        "*** {\n",
        "Grandchild para 1.\n\n",
        "Grandchild para 2.\n",
        "}\n\n",
        "* Switch U\n",
        "*. Switch O\n",
        "*x Switch T1\n",
        "*v Switch T2\n",
        "*. Switch O2\n\n",
        "> *x Quoted todo\n",
        "> > *v Doubly quoted todo\n\n",
        "```\n",
        "*x Code todo ignored\n",
        "```\n\n",
        "table { T\n",
        "| *x Table todo disabled\n",
        "}\n",
    );

    let res = render_mem(src, &[], "", &[], true);
    assert_balanced_html(&res.html);
    assert_no_xss(&res.html);

    assert!(
        res.html
            .contains("<li class=\"item_unordered\"><p>Child para 1.</p>\n<p>Child para 2.</p>"),
        "Nested multiline child escaped its <li>!\n{}",
        res.html
    );
    assert!(
        res.html
            .contains("<li class=\"item_unordered\"><p>Grandchild para 1.</p>\n<p>Grandchild para 2.</p>\n</li>"),
        "Nested multiline grandchild escaped its <li>!\n{}",
        res.html
    );

    let interactive_count = res.html.matches("class=\"todo-toggle-form\"").count();
    assert_eq!(interactive_count, 6, "HTML:\n{}", res.html);

    let mut cur = src.to_string();
    for i in 0..interactive_count {
        cur = toggle_todo_in_source(&cur, i).unwrap_or_else(|| panic!("missing todo #{i}"));
    }
    assert!(toggle_todo_in_source(&cur, interactive_count).is_none());
    assert!(cur.contains("****x L4 done"));
    assert!(cur.contains("*****v L5 open"));
    assert!(cur.contains("*v Switch T1"));
    assert!(cur.contains("*x Switch T2"));
    assert!(cur.contains("> *v Quoted todo"));
    assert!(cur.contains("> > *x Doubly quoted todo"));
    assert!(cur.contains("*x Code todo ignored"));
    assert!(cur.contains("| *x Table todo disabled"));
}

#[test]
fn torture_links_interwiki_urls_and_tags_matrix() {
    let pages = vec![
        "".to_string(),
        "projects/alpha/spec".to_string(),
        "projects/beta/notes".to_string(),
        "archive/notes".to_string(),
    ];
    let mut custom = BTreeMap::new();
    custom.insert("mywiki".to_string(), "https://wiki.local/{NAME}".to_string());
    let iw = InterwikiTable::from_custom(custom);

    let src = concat!(
        "Links: [[spec]], [[SPEC]], [[spec.myco]], [[notes]], [[beta/notes]], [[/archive/notes]], ",
        "[[../beta/notes]], [[./sub]], [[/]], [[index#top]], [[#local-h]], [[>not-iw]], [[/_/all]], ",
        "[[missing-one]], [[]], [[unclosed\n",
        "Interwiki: [[gh>a/b]], [[GH>a/b|Upper]], [[ddg>a b&c]], [[mywiki>page1]], [[nope>x]]\n",
        "URLs: https://a.test/x?p=1&q=2#h (http://b.test/p) gemini://c.test/ gopher://d.test/ ftp://e.test/f. https://f.test/bang!\n",
        "Tags: #sol (#par) [#brk] {#brc} ,#com ;#sem :#col #Mix_1-2 ",
        "#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa ",
        "no#attached #123 # #aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa ",
        "#a/b #a#b #a>b \\#esc `#code` [[spec#frag]] https://x.test/#frag\n",
    );

    let res = render_mem_full(src, &pages, "projects/alpha/page", &[], &[], &iw, false, false, None);
    assert_balanced_html(&res.html);
    assert_no_xss(&res.html);

    assert!(res.html.contains("href=\"/projects/alpha/spec\""));
    assert!(res.html.contains("class=\"wikilink ambiguous\""));
    assert!(res.html.contains("href=\"/projects/beta/notes\""));
    assert!(res.html.contains("href=\"/archive/notes\""));
    assert!(res.html.contains("href=\"/projects/alpha/sub\" class=\"wikilink missing\""));
    assert!(res.html.contains("href=\"/#top\""));
    assert!(res.html.contains("href=\"/projects/alpha/page#local-h\""));
    assert!(res.html.contains("href=\"/_/all\""));
    assert!(res.html.contains("href=\"https://github.com/a/b\""));
    assert!(res.html.contains("href=\"https://duckduckgo.com/?q=a%20b%26c\""));
    assert!(res.html.contains("href=\"https://wiki.local/page1\""));
    assert!(res.html.contains("wikilink_failed-interwiki"));

    assert!(res.html.contains("href=\"https://a.test/x?p=1&amp;q=2#h\""));
    assert!(res.html.contains("(<a href=\"http://b.test/p\""));
    assert!(res.html.contains("href=\"gemini://c.test/\""));
    assert!(res.html.contains("href=\"gopher://d.test/\""));
    assert!(res.html.contains("href=\"ftp://e.test/f\""));
    assert!(res.html.contains("href=\"https://f.test/bang\""));

    let expected_tags = vec![
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "brc",
        "brk",
        "col",
        "com",
        "mix_1-2",
        "par",
        "sem",
        "sol",
    ];
    let extracted = categories::extract_tags(src);
    assert_eq!(extracted, expected_tags);
    for t in &expected_tags {
        assert!(
            res.html.contains(&format!("href=\"/_/categories/{t}\"")),
            "rendered HTML missing tag #{t}"
        );
    }
    for bad in ["attached", "123", "esc", "code", "frag"] {
        assert!(
            !res.html.contains(&format!("href=\"/_/categories/{bad}\"")),
            "rendered HTML falsely tagged #{bad}"
        );
    }
}

#[test]
fn torture_transclusions_cycles_depth_sections_and_shared_mode() {
    let pages: Vec<String> = vec![
        "self_loop",
        "cyc_a",
        "cyc_b",
        "cyc_c",
        "d0",
        "d1",
        "d2",
        "d3",
        "d4",
        "d5",
        "d6",
        "rich",
        "dir1/dup",
        "dir2/dup",
    ]
    .into_iter()
    .map(String::from)
    .collect();

    let docs = [
        ("self_loop", "Intro.\n\n<= self_loop | full"),
        ("cyc_a", "A body.\n\n<= cyc_b | full"),
        ("cyc_b", "B body.\n\n<= cyc_c | full"),
        ("cyc_c", "C body.\n\n<= cyc_a | full"),
        ("d0", "D0\n\n<= d1 | full"),
        ("d1", "D1\n\n<= d2 | full"),
        ("d2", "D2\n\n<= d3 | full"),
        ("d3", "D3\n\n<= d4 | full"),
        ("d4", "D4\n\n<= d5 | full"),
        ("d5", "D5\n\n<= d6 | full"),
        ("d6", "D6 REACHED"),
        (
            "rich",
            "Rich intro paragraph.\n\n= Sec\n\nFirst sec.\n\n= Sec\n\nSecond sec.\n\n*x Todo inside transclusion\n\n= End\n\nFinal.\n",
        ),
    ];
    let media = [(
        "rich",
        PageMedia {
            name: "rich.png".to_string(),
            url: "/rich.png".to_string(),
            kind: "image",
            size_human: "12 KB".to_string(),
        },
    )];

    let r_self = render_mem(docs[0].1, &pages, "self_loop", &docs, false);
    assert_balanced_html(&r_self.html);
    assert!(r_self.html.contains("Circular transclusion"));

    let r_cyc = render_mem(docs[1].1, &pages, "cyc_a", &docs, false);
    assert_balanced_html(&r_cyc.html);
    assert!(r_cyc.html.contains("A body."));
    assert!(r_cyc.html.contains("B body."));
    assert!(r_cyc.html.contains("C body."));
    assert!(r_cyc.html.contains("Circular transclusion"));

    let r_depth = render_mem(docs[4].1, &pages, "d0", &docs, false);
    assert_balanced_html(&r_depth.html);
    assert!(r_depth.html.contains("D5"));
    assert!(r_depth.html.contains("Transclusion depth limit"));
    assert!(!r_depth.html.contains("D6 REACHED"));

    let selector_doc = concat!(
        "<= rich | overview\n",
        "<= rich | attachment\n",
        "<= rich | description\n",
        "<= rich | description attachment\n",
        "<= rich | text notitle\n",
        "<= rich | full blend\n",
        "<= rich | link\n",
        "<= rich#sec-2 | full\n",
        "<= dup | full\n",
        "<= missing_page | full\n",
        "<= https://example.com | full\n",
        "<= gh>a/b | full\n",
        "<=\n",
    );
    let r_sel = render_mem_full(
        selector_doc,
        &pages,
        "host",
        &docs,
        &media,
        &InterwikiTable::default(),
        true,
        false,
        None,
    );
    assert_balanced_html(&r_sel.html);
    assert_no_xss(&r_sel.html);
    assert!(r_sel.html.contains("Second sec."));
    assert!(r_sel.html.contains("Ambiguous transclusion"));
    assert!(r_sel.html.contains("Missing transclusion:"));
    assert!(r_sel.html.contains("Cannot transclude URL"));
    assert!(r_sel.html.contains("Cannot transclude interwiki"));
    assert!(r_sel.html.contains("Missing transclusion target"));
    assert!(!r_sel.html.contains("todo-toggle-form"));

    let r_shared = render_mem_full(
        "<= rich | overview\n<= rich | link\n[[d0|Internal]]\n#secret",
        &pages,
        "host",
        &docs,
        &media,
        &InterwikiTable::default(),
        false,
        true,
        Some("/_/share/tok123/asset"),
    );
    assert_balanced_html(&r_shared.html);
    assert!(r_shared.html.contains("/_/share/tok123/asset/rich.png"));
    assert!(!r_shared.html.contains("href=\"/d0\""));
    assert!(!r_shared.html.contains("href=\"/_/categories/secret\""));
}

#[test]
fn torture_img_galleries_captions_and_ref_extraction() {
    let pages = vec!["notes/target".to_string()];
    let src = concat!(
        "img { one.png { Single //line// [[target]] } }\n\n",
        "img side {\n",
        "  wonly.png | 300\n",
        "  honly.png | *200\n",
        "  noisy.png | 120px*80px { Caption with { nested { braces } } }\n",
        "  multi.png | 400*300 {\n",
        "    First line of caption\n",
        "    Second line with [[target|Cap Link]] and **bold**\n",
        "  }\n",
        "  missing_local_no_ext\n",
        "}\n\n",
        "img {}\n\n",
        "img grid {\n",
        "  unclosed.png\n",
    );

    let res = render_mem(src, &pages, "", &[], false);
    assert_balanced_html(&res.html);
    assert_no_xss(&res.html);

    assert!(res.html.contains("img-gallery_one-image img-gallery_layout-normal"));
    assert!(res.html.contains("img-gallery_many-images img-gallery_layout-side"));
    assert!(res.html.contains("width=\"300\">"));
    assert!(res.html.contains("height=\"200\">"));
    assert!(res.html.contains("width=\"120\" height=\"80\""));
    assert!(res.html.contains("Caption with { nested { braces } }"));
    assert!(res.html.contains("First line of caption<br>\nSecond line with"));
    assert!(res.html.contains("class=\"wikilink missing\">missing_local_no_ext</a>"));

    let refs = extract_refs(src);
    assert_valid_ref_spans(src, &refs);
    let pairs: Vec<(&str, RefKind)> = refs.iter().map(|r| (r.target.as_str(), r.kind)).collect();
    assert_eq!(
        pairs,
        vec![
            ("one.png", RefKind::ImgEntry),
            ("target", RefKind::InlineLink),
            ("wonly.png", RefKind::ImgEntry),
            ("honly.png", RefKind::ImgEntry),
            ("noisy.png", RefKind::ImgEntry),
            ("multi.png", RefKind::ImgEntry),
            ("target", RefKind::InlineLink),
            ("missing_local_no_ext", RefKind::ImgEntry),
            ("unclosed.png", RefKind::ImgEntry),
        ]
    );
}

#[test]
fn torture_xss_html_injection_and_protocol_security() {
    let src = concat!(
        "= <script>alert('h1')</script> \"quotes\"\n\n",
        "<script>alert(1)</script> <img src=x onerror=alert(2)> <svg/onload=alert(3)>\n\n",
        "[[javascript:alert(1)|js1]]\n",
        "[[JAVASCRIPT:alert(2)|js2]]\n",
        "[[JaVaScRiPt:alert(3)|js3]]\n",
        "[[vbscript:msgbox(1)|vbs]]\n",
        "[[data:text/html,<script>alert(4)</script>|data]]\n",
        "[[//evil.example/proto-rel|proto]]\n\n",
        "=> javascript:alert(5) | <script>alert(6)</script> | <img src=x onerror=alert(7)>\n",
        "=> data:text/html,xss | Data Rocket\n\n",
        "img {\n",
        "  javascript:alert(8) { <script>alert(9)</script> }\n",
        "  data:image/svg+xml,<svg onload=alert(10)>\n",
        "}\n\n",
        "```rust\" onmouseover=\"alert(11)\" data-x=\"\n",
        "</code></pre><script>alert(12)</script>\n",
        "```\n\n",
        "table { <script>alert(13)</script> \"'&\n",
        "! <b onclick=\"alert(14)\">H</b>\n",
        "| <iframe src=\"javascript:alert(15)\"></iframe>\n",
        "}\n",
    );

    let res = render_mem(src, &[], "", &[], true);
    assert_balanced_html(&res.html);
    assert_no_xss(&res.html);

    assert!(!res.html.contains("href=\"//evil.example"));
}

#[test]
fn torture_unicode_crlf_eof_and_weird_whitespace() {
    for empty in ["", " ", "\t", "\n\n\n", "\r\n\r\n", "   \t  \r\n"] {
        let res = render_mem(empty, &[], "", &[], true);
        assert_balanced_html(&res.html);
        assert!(res.html.is_empty());
    }

    let src = "= 日本語 & 🍄\r\n\r\n**👨‍👩‍👧‍👦** //مرحبا// `שלום` ++cafe\u{0301}++\r\n*x タスク\r\n*v 完了\r\n\0NUL\0byte\rweird-cr";
    let res = render_mem(src, &[], "", &[], true);
    assert_balanced_html(&res.html);
    assert_no_xss(&res.html);
    assert!(res.html.contains("<strong>👨‍👩‍👧‍👦</strong>"));
    assert!(res.html.contains("<em>مرحبا</em>"));
    assert!(res.html.contains("<code>שלום</code>"));
    assert_eq!(res.html.matches("class=\"todo-toggle-form\"").count(), 2);

    let toggled = toggle_todo_in_source(src, 0).unwrap();
    assert!(toggled.contains("*v タスク\r\n"));
    let toggled2 = toggle_todo_in_source(&toggled, 1).unwrap();
    assert!(toggled2.contains("*x 完了\r\n"));
}

#[test]
fn torture_pathological_stress_depth_and_quadratic_resistance() {
    let limit = Duration::from_secs(3);

    let deep_quote = format!("{}deep!", "> ".repeat(500));
    let t0 = Instant::now();
    let r_q = render_mem(&deep_quote, &[], "", &[], false);
    assert!(t0.elapsed() < limit, "deep quote too slow: {:?}", t0.elapsed());
    assert_balanced_html(&r_q.html);
    assert!(r_q.html.contains("deep!"));

    let mut deep_list = String::new();
    for lvl in 1..=200 {
        deep_list.push_str(&"*".repeat(lvl));
        deep_list.push_str(&format!(" item {lvl}\n"));
    }
    let t0 = Instant::now();
    let r_l = render_mem(&deep_list, &[], "", &[], false);
    assert!(t0.elapsed() < limit, "deep list too slow: {:?}", t0.elapsed());
    assert_balanced_html(&r_l.html);
    assert!(r_l.html.contains("item 200"));

    let mut deep_table = String::new();
    for i in 0..100 {
        deep_table.push_str(&format!("table {{ T{i}\n| {{\n"));
    }
    deep_table.push_str("CORE");
    for _ in 0..100 {
        deep_table.push_str("\n}\n}\n");
    }
    let t0 = Instant::now();
    let r_t = render_mem(&deep_table, &[], "", &[], false);
    assert!(t0.elapsed() < limit, "deep table too slow: {:?}", t0.elapsed());
    assert_balanced_html(&r_t.html);
    assert!(r_t.html.contains("CORE"));

    // 4. 20,000 unclosed `[[` on a single line (proves O(N), not O(N^2)!)
    let unclosed_links = "[[".repeat(10_000);
    let t0 = Instant::now();
    let r_u = render_mem(&unclosed_links, &[], "", &[], false);
    let refs_u = extract_refs(&unclosed_links);
    let tags_u = categories::extract_tags(&unclosed_links);
    assert!(
        t0.elapsed() < limit,
        "unclosed [[ triggered quadratic blowup: {:?}",
        t0.elapsed()
    );
    assert_balanced_html(&r_u.html);
    assert!(refs_u.is_empty());
    assert!(tags_u.is_empty());

    let style_storm = "**//++~~__^^,,".repeat(1_500);
    let t0 = Instant::now();
    let r_s = render_mem(&style_storm, &[], "", &[], false);
    assert!(t0.elapsed() < limit, "style storm too slow: {:?}", t0.elapsed());
    assert_balanced_html(&r_s.html);

    let punct_storm = "`\\|!{}[]<>#=>*".repeat(1_500);
    let t0 = Instant::now();
    let r_p = render_mem(&punct_storm, &[], "", &[], true);
    let refs_p = extract_refs(&punct_storm);
    let _ = categories::extract_tags(&punct_storm);
    let _ = toggle_todo_in_source(&punct_storm, 0);
    assert!(t0.elapsed() < limit, "punct storm too slow: {:?}", t0.elapsed());
    assert_balanced_html(&r_p.html);
    assert_no_xss(&r_p.html);
    assert_valid_ref_spans(&punct_storm, &refs_p);
}

#[test]
fn torture_deterministic_adversarial_fuzzing_500_documents() {
    // Deterministic xorshift64 PRNG so any failure is 100% reproducible.
    let mut seed: u64 = 0x5EED_C0DE_DEAD_BEEF;
    let mut next_u64 = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    let tokens: &[&str] = &[
        "= ", "== ", "=== ", "==== ", "===== ",
        "**", "//", "++", "~~", "__", "^^", ",,",
        "`", "```", "```rust\n", "\n```\n",
        "[[", "]]", "|", "!", "!!", "||",
        "{", "}", "\\", "\\\\", "\\|", "\\]", "\\{", "\\}",
        "=> ", "<= ", "----\n", "> ", ">> ",
        "* ", "** ", "*** ", "*. ", "*x ", "*v ", "**x ", "**v ",
        "table { ", "img { ", "img grid { ", "img side { ",
        "#tag ", "#123 ", "https://ex.test/a ", "gh>a/b", "bad>x",
        "javascript:alert(1)", "<script>x</script>", "<img onerror=1>",
        "\"'", "&<>", "\n", "\r\n", "\n\n", " ", "\t",
        "text", "日本語", "🍄", "👨‍👩‍👧‍👦", "مرحبا", "300*200", "overview", "full", "blend",
    ];

    let pages = vec!["".to_string(), "text".to_string(), "a/b".to_string()];
    let docs = [("text", "Doc text.\n\n<= a/b | overview"), ("a/b", "Sub doc.")];

    for case_idx in 0..500 {
        let len = 20 + (next_u64() % 120) as usize;
        let mut doc = String::with_capacity(len * 4);
        for _ in 0..len {
            let tok = tokens[(next_u64() as usize) % tokens.len()];
            doc.push_str(tok);
        }

        let _blocks = parser::parse_document(&doc);

        let r1 = render_mem(&doc, &pages, "fuzz", &docs, true);
        assert_balanced_html(&r1.html);
        assert_no_xss(&r1.html);

        let r2 = render_mem_full(
            &doc,
            &pages,
            "fuzz",
            &docs,
            &[],
            &InterwikiTable::default(),
            false,
            true,
            Some("/_/share/tok/asset"),
        );
        assert_balanced_html(&r2.html);
        assert_no_xss(&r2.html);

        let refs = extract_refs(&doc);
        assert_valid_ref_spans(&doc, &refs);

        let _ = categories::extract_tags(&doc);

        if let Some(toggled) = toggle_todo_in_source(&doc, 0) {
            let rt = render_mem(&toggled, &pages, "fuzz", &docs, true);
            assert_balanced_html(&rt.html);
            assert_no_xss(&rt.html);
        }

        let _ = case_idx;
    }
}
