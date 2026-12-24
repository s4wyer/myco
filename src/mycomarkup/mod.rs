pub mod ast;
pub mod html;
pub mod parser;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

use crate::interwiki::InterwikiTable;
use crate::wiki::{PageMedia, Wiki, action_url};

pub use ast::{
    Block, ImgEntry, ImgLayout, LinkRef, ListItem, ListMarker, RefKind, RenderOptions,
    RenderedPage, RocketEntry, Span, StyleKind, TableCell, TocEntry, Transclusion,
    TransclusionSelector,
};
pub(crate) use ast::lines_into_owned;

pub fn render_with_wiki(
    src: &str,
    wiki: &Wiki,
    all_pages: &[String],
    current_page: &str,
    interwiki: &InterwikiTable,
) -> RenderedPage {
    let toggle_url = action_url("/_/toggle-todo", current_page);
    let opts = RenderOptions {
        interwiki,
        interactive_todos: true,
        todo_toggle_url: Some(&toggle_url),
        shared_asset_prefix: None,
        hide_internal_links: false,
    };
    render_with_options(src, wiki, all_pages, current_page, opts)
}

pub fn render_read_only(
    src: &str,
    wiki: &Wiki,
    all_pages: &[String],
    current_page: &str,
    interwiki: &InterwikiTable,
) -> RenderedPage {
    let opts = RenderOptions {
        interwiki,
        interactive_todos: false,
        todo_toggle_url: None,
        shared_asset_prefix: None,
        hide_internal_links: false,
    };
    render_with_options(src, wiki, all_pages, current_page, opts)
}

pub fn render_shared(
    src: &str,
    wiki: &Wiki,
    all_pages: &[String],
    current_page: &str,
    interwiki: &InterwikiTable,
    asset_prefix: &str,
) -> RenderedPage {
    let opts = RenderOptions {
        interwiki,
        interactive_todos: false,
        todo_toggle_url: None,
        shared_asset_prefix: Some(asset_prefix),
        hide_internal_links: true,
    };
    render_with_options(src, wiki, all_pages, current_page, opts)
}

fn render_with_options(
    src: &str,
    wiki: &Wiki,
    all_pages: &[String],
    current_page: &str,
    opts: RenderOptions<'_>,
) -> RenderedPage {
    let mut visited = vec![current_page.to_string()];
    let pages_cache: RefCell<HashMap<String, Option<String>>> = RefCell::new(HashMap::new());
    let dirs: RefCell<HashMap<PathBuf, Vec<String>>> = RefCell::new(HashMap::new());
    let dir_has = |p: &str, exact: bool| -> bool {
        let t = p.trim().trim_matches('/');
        if t.is_empty() || t.contains("..") {
            return true;
        }
        let (dir, leaf) = (wiki.asset_dir_for_page(t), t.rsplit('/').next().unwrap_or(t));
        let mut cache = dirs.borrow_mut();
        let names = cache.entry(dir.clone()).or_insert_with(|| {
            std::fs::read_dir(&dir)
                .ok().into_iter().flatten().flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|n| !n.starts_with('.') && !n.to_ascii_lowercase().ends_with(".myco"))
                .collect()
        });
        names.iter().any(|n| if exact { n == leaf } else { n.rsplit_once('.').is_some_and(|(s, _)| s.eq_ignore_ascii_case(leaf)) })
    };
    html::render_internal(
        src,
        all_pages,
        current_page,
        &|p| {
            let mut cache = pages_cache.borrow_mut();
            if let Some(hit) = cache.get(p) {
                return hit.clone();
            }
            let val = wiki.read_page(p).ok().flatten();
            cache.insert(p.to_string(), val.clone());
            val
        },
        &|p| {
            let key = if p.is_empty() { "index" } else { p };
            dir_has(key, false).then(|| wiki.find_page_media(p)).flatten()
        },
        &|p| dir_has(p, true) && wiki.resolve_asset(p).is_some(),
        opts,
        0,
        &mut visited,
    )
}

pub fn render_page_media_html(media: &PageMedia, shared_asset_prefix: Option<&str>) -> String {
    html::render_page_media_html(media, shared_asset_prefix)
}

pub fn extract_refs(src: &str) -> Vec<LinkRef> {
    parser::extract_refs(src)
}

pub fn toggle_todo_in_source(src: &str, target_index: usize) -> Option<String> {
    parser::toggle_todo_in_source(src, target_index)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render_mem(
        src: &str,
        pages: &[String],
        current: &str,
        docs: &[(&str, &str)],
    ) -> RenderedPage {
        let iw = InterwikiTable::default();
        let mut visited = vec![current.to_string()];
        html::render_internal(
            src,
            pages,
            current,
            &|p| {
                docs.iter()
                    .find(|(k, _)| *k == p)
                    .map(|(_, v)| (*v).to_string())
            },
            &|_| None,
            &|p| {
                p.ends_with(".png")
                    || p.ends_with(".mp4")
                    || p.ends_with(".mp3")
                    || p.ends_with(".pdf")
            },
            RenderOptions {
                interwiki: &iw,
                interactive_todos: false,
                todo_toggle_url: None,
                shared_asset_prefix: None,
                hide_internal_links: false,
            },
            0,
            &mut visited,
        )
    }

    #[test]
    fn renders_headings_toc_inline_styles_tags_and_interwiki_links() {
        let pages = vec![
            "projects/wiki/ideas".to_string(),
            "work/notes".to_string(),
            "personal/notes".to_string(),
        ];
        let src = "= About [[ideas]]\n\n**Bold**, //italic//, `[[ideas]]`, ++hi++, ~~old~~, __u__, ^^2^^, ,,x,, #rust.\nSee [[ideas|my ideas]], [[missing]], [[notes]], [[gh>rust-lang/rust|Rust]], [[lobsters>t/rust]], and [[badprefix>x]].\n\n== Details\n";
        let res = render_mem(src, &pages, "", &[]);
        assert!(res.html.contains("<h2 id=\"about-ideas\">About <a href=\"/projects/wiki/ideas\" class=\"wikilink\">ideas</a>"));
        assert!(res.html.contains("<strong>Bold</strong>"));
        assert!(res.html.contains("<em>italic</em>"));
        assert!(res.html.contains("<code>[[ideas]]</code>"));
        assert!(res.html.contains("<mark>hi</mark>"));
        assert!(res.html.contains("<s>old</s>"));
        assert!(res.html.contains("<u>u</u>"));
        assert!(res.html.contains("<sup>2</sup>"));
        assert!(res.html.contains("<sub>x</sub>"));
        assert!(res.html.contains("<a href=\"/_/categories/rust\" class=\"tag-link\">#rust</a>"));
        assert!(res.html.contains("href=\"https://github.com/rust-lang/rust\""));
        assert!(res.html.contains("src=\"https://icon.horse/icon/github.com?fallback=404\""));
        assert!(res.html.contains("data-fallback-src=\"https://icons.duckduckgo.com/ip3/github.com.ico\""));
        assert!(res.html.contains("referrerpolicy=\"no-referrer\""));
        assert!(res.html.contains("href=\"https://lobste.rs/t/rust\""));
        assert!(res.html.contains("src=\"https://icon.horse/icon/lobste.rs?fallback=404\""));
        assert!(res.html.contains("wikilink_failed-interwiki"));
        assert!(res.html.contains("class=\"wikilink missing\""));
        assert!(res.html.contains("class=\"wikilink ambiguous\""));
        assert_eq!(res.toc.len(), 2);
        assert_eq!(res.toc[0].id, "about-ideas");
        assert_eq!(res.toc[1].level, 3);
    }

    #[test]
    fn renders_lists_todos_launchpad_descriptions_tables_and_quotes() {
        let src = "* item 1\n** nested\n*v done\n*x todo\n\n=> ideas | Great Ideas | Extra note\n=> lobsters>t/rust | **Rust** on Lobsters\n\n> Quoted line\n\ntable { Sample\n! Col A ! Col B\n| 1 | 2\n}\n";
        let pages = vec!["projects/ideas".to_string()];
        let res = render_mem(src, &pages, "", &[]);
        assert!(res.html.contains("<li class=\"item_unordered\">"));
        assert!(res.html.contains("class=\"item_todo item_todo-done\""));
        assert!(res.html.contains("checked"));
        assert!(res.html.contains("class=\"launchpad\""));
        assert!(res.html.contains("href=\"/projects/ideas\""));
        assert!(res.html.contains("class=\"rocket-desc\""));
        assert!(res.html.contains("Extra note"));
        assert!(res.html.contains("href=\"https://lobste.rs/t/rust\""));
        assert!(res.html.contains("<strong>Rust</strong> on Lobsters"));
        assert!(res.html.contains("<blockquote>"));
        assert!(res.html.contains("<caption>Sample</caption>"));
        assert!(res.html.contains("<th>"));
    }

    #[test]
    fn renders_transclusion_selectors_no_title_sections_and_stops_cycles() {
        let pages = vec!["a".to_string(), "b".to_string()];
        let docs = [
            ("a", "First paragraph.\n\nSecond paragraph.\n\n<= b | full"),
            (
                "b",
                "Hello from B.\n\n= Intro\n\nIntro text.\n\n= Next\n\nNext text.\n\n<= a | overview",
            ),
        ];
        let res = render_mem(docs[0].1, &pages, "a", &docs);
        assert!(res.html.contains("Hello from B."));
        assert!(res.html.contains("Intro text."));
        assert!(res.html.contains("Circular transclusion"));

        let ov = render_mem("<= b | overview blend", &pages, "", &docs);
        assert!(ov.html.contains("Hello from B."));
        assert!(!ov.html.contains("Intro text."));
        assert!(ov.html.contains("transclusion-blend"));

        let nt = render_mem("<= b | description no-title", &pages, "", &docs);
        assert!(nt.html.contains("Hello from B."));
        assert!(!nt.html.contains("transclusion-link"));

        let sec = render_mem("<= b#intro | full", &pages, "", &docs);
        assert!(sec.html.contains("Intro text."));
        assert!(!sec.html.contains("Next text."));
    }

    #[test]
    fn toggles_todos_in_source_and_skips_code_blocks() {
        let src = "*x first\n```\n*x ignored\n```\n**v second\n> *x third\n";
        let t0 = toggle_todo_in_source(src, 0).unwrap();
        assert!(t0.starts_with("*v first\n"));
        let t1 = toggle_todo_in_source(&t0, 1).unwrap();
        assert!(t1.contains("**x second\n"));
        let t2 = toggle_todo_in_source(&t1, 2).unwrap();
        assert!(t2.contains("> *v third\n"));
        assert!(t2.contains("```\n*x ignored\n```"));
        assert!(toggle_todo_in_source(&t2, 3).is_none());
    }

    #[test]
    fn renders_img_gallery_and_inline_media() {
        let src = "img grid {\n  photo.png | 300*200 { A //nice// photo }\n  clip.mp4\n  song.mp3\n  paper.pdf\n}\n";
        let res = render_mem(src, &[], "", &[]);
        assert!(res.html.contains("img-gallery_layout-grid"));
        assert!(res.html.contains("<img src=\"/photo.png\""));
        assert!(res.html.contains("width=\"300\""));
        assert!(res.html.contains("<em>nice</em>"));
        assert!(res.html.contains("<video controls preload=\"metadata\" src=\"/clip.mp4\"></video>"));
        assert!(res.html.contains("<audio controls preload=\"metadata\" src=\"/song.mp3\"></audio>"));
        assert!(res.html.contains("<object data=\"/paper.pdf\" type=\"application/pdf\""));
    }

    #[test]
    fn extracts_refs_with_exact_byte_spans_and_skips_code() {
        let src = "See [[ideas]] and `[[ignored]]`.\n\n=> target | lbl\n<= trans | full\n\n```\n[[also-ignored]]\n=> ignored\n```\n\nimg {\n  pic.png { [[caplink]] }\n}\n";
        let refs = extract_refs(src);
        let found: Vec<(&str, RefKind)> = refs
            .iter()
            .map(|r| (&src[r.target_span.clone()], r.kind))
            .collect();
        assert_eq!(
            found,
            vec![
                ("ideas", RefKind::InlineLink),
                ("target", RefKind::RocketLink),
                ("trans", RefKind::Transclusion),
                ("pic.png", RefKind::ImgEntry),
                ("caplink", RefKind::InlineLink),
            ]
        );
    }
}
