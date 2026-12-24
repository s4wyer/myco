use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;

use crate::categories;
use crate::interwiki;
use crate::mycomarkup::parser::{parse_document, parse_inline};
use crate::mycomarkup::{
    Block, ImgEntry, ImgLayout, ListMarker, RenderOptions, RenderedPage, Span, StyleKind,
    TocEntry, Transclusion, TransclusionSelector,
};
use crate::text::{
    escape_attr, escape_html as escape_text, push_escaped_attr,
    push_escaped_html as push_escaped_text,
};
use crate::wiki::{MediaKind, PageMedia, media_kind_for_url, page_url};
use crate::wikilink::{self, WikiLinkTarget};

const MAX_TRANSCLUDE_DEPTH: usize = 5;

#[allow(clippy::too_many_arguments)]
pub fn render_internal<R, M, A>(
    src: &str,
    all_pages: &[String],
    current_page: &str,
    read_page: &R,
    find_media: &M,
    asset_exists: &A,
    opts: RenderOptions<'_>,
    depth: usize,
    visited: &mut Vec<String>,
) -> RenderedPage
where
    R: Fn(&str) -> Option<String>,
    M: Fn(&str) -> Option<PageMedia>,
    A: Fn(&str) -> bool,
{
    let blocks = parse_document(src);
    let mut toc = Vec::new();
    let mut tags = BTreeSet::new();
    let mut slug_counts = HashMap::new();
    let mut out = String::with_capacity(src.len() * 2 + 256);

    let mut ctx = RenderCtx {
        all_pages,
        current_page,
        read_page,
        find_media,
        asset_exists,
        opts,
        depth,
        in_table: false,
        collect_tags: depth == 0,
        todo_counter: 0,
        visited,
        slug_counts: &mut slug_counts,
        toc: if depth == 0 { Some(&mut toc) } else { None },
        tags: if depth == 0 { Some(&mut tags) } else { None },
    };

    for block in &blocks {
        ctx.render_block(block, &mut out);
    }

    RenderedPage {
        html: out,
        toc,
        tags: tags.into_iter().collect(),
    }
}

struct RenderCtx<'a, R, M, A> {
    all_pages: &'a [String],
    current_page: &'a str,
    read_page: &'a R,
    find_media: &'a M,
    asset_exists: &'a A,
    opts: RenderOptions<'a>,
    depth: usize,
    in_table: bool,
    collect_tags: bool,
    todo_counter: usize,
    visited: &'a mut Vec<String>,
    slug_counts: &'a mut HashMap<String, usize>,
    toc: Option<&'a mut Vec<TocEntry>>,
    tags: Option<&'a mut BTreeSet<String>>,
}

impl<'a, R, M, A> RenderCtx<'a, R, M, A>
where
    R: Fn(&str) -> Option<String>,
    M: Fn(&str) -> Option<PageMedia>,
    A: Fn(&str) -> bool,
{
    fn rewrite_asset_url(&self, raw_url: &str) -> String {
        rewrite_shared_url(raw_url, self.opts.shared_asset_prefix)
    }

    fn emit_shared_span(&mut self, label: &str, format_label: bool, out: &mut String) {
        out.push_str("<span class=\"shared-internal-link\">");
        self.render_link_label(label, format_label, out);
        out.push_str("</span>");
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_anchor(
        &mut self,
        href: &str,
        extra_class: &str,
        class_suffix: &str,
        title: Option<&str>,
        label: &str,
        format_label: bool,
        out: &mut String,
    ) {
        out.push_str("<a href=\"");
        push_escaped_attr(out, href);
        out.push_str("\" class=\"");
        out.push_str(extra_class);
        out.push_str(class_suffix);
        out.push('"');
        if let Some(t) = title {
            out.push_str(" title=\"");
            push_escaped_attr(out, t);
            out.push('"');
        }
        out.push('>');
        self.render_link_label(label, format_label, out);
        out.push_str("</a>");
    }

    fn emit_transclusion_section(
        &self,
        xcl: &Transclusion<'_>,
        link_url: &str,
        link_label: &str,
        body_html: &str,
        out: &mut String,
    ) {
        let cls = if xcl.blend {
            "transclusion transclusion-blend"
        } else {
            "transclusion"
        };
        out.push_str("<section class=\"");
        out.push_str(cls);
        out.push_str("\">");
        if !xcl.blend && !xcl.no_title && !self.opts.hide_internal_links {
            out.push_str("<a class=\"transclusion-link\" href=\"");
            push_escaped_attr(out, link_url);
            out.push_str("\">");
            push_escaped_text(out, link_label);
            out.push_str("</a>");
        }
        out.push_str("<div class=\"transclusion-body\">");
        out.push_str(body_html);
        out.push_str("</div></section>\n");
    }

    fn render_block(&mut self, block: &Block<'_>, out: &mut String) {
        match block {
            Block::Heading { level, lines } => {
                // Page title uses h1, so Mycomarkup `=`..`====` maps to h2..h5.
                let html_level = (*level + 1).clamp(2, 6);
                let (plain, slug) = next_heading_slug(self.slug_counts, lines);

                if let Some(toc_vec) = self.toc.as_deref_mut()
                    && !slug.is_empty()
                    && !plain.trim().is_empty()
                {
                    toc_vec.push(TocEntry {
                        level: html_level,
                        text: plain.trim().to_string(),
                        id: slug.clone(),
                    });
                }

                let _ = write!(out, "<h{html_level}");
                if !slug.is_empty() {
                    out.push_str(" id=\"");
                    push_escaped_attr(out, &slug);
                    out.push('"');
                }
                out.push('>');
                self.render_lines(lines, out);
                if !slug.is_empty() {
                    out.push_str("<a class=\"heading-anchor\" href=\"#");
                    push_escaped_attr(out, &slug);
                    out.push_str("\" aria-label=\"Link to section\">§</a>");
                }
                let _ = writeln!(out, "</h{html_level}>");
            }

            Block::Paragraph { lines } => {
                out.push_str("<p>");
                self.render_lines(lines, out);
                out.push_str("</p>\n");
            }

            Block::CodeBlock { language, content } => {
                out.push_str("<pre class=\"codeblock\"><code");
                if !language.is_empty() {
                    out.push_str(" class=\"language-");
                    push_escaped_attr(out, language);
                    out.push('"');
                }
                out.push('>');
                push_escaped_text(out, content);
                out.push_str("</code></pre>\n");
            }

            Block::Quote { blocks } => {
                out.push_str("<blockquote>\n");
                for b in blocks {
                    self.render_block(b, out);
                }
                out.push_str("</blockquote>\n");
            }

            Block::ThematicBreak => {
                out.push_str("<hr>\n");
            }

            Block::List { marker, items } => {
                let tag = if *marker == ListMarker::Ordered {
                    "ol"
                } else {
                    "ul"
                };
                out.push('<');
                out.push_str(tag);
                out.push_str(">\n");
                for item in items {
                    match item.marker {
                        ListMarker::Unordered => out.push_str("<li class=\"item_unordered\">"),
                        ListMarker::Ordered => out.push_str("<li class=\"item_ordered\">"),
                        ListMarker::Todo | ListMarker::TodoDone => {
                            let done = item.marker == ListMarker::TodoDone;
                            if done {
                                out.push_str("<li class=\"item_todo item_todo-done\">");
                            } else {
                                out.push_str("<li class=\"item_todo\">");
                            }
                            if self.opts.interactive_todos
                                && self.depth == 0
                                && !self.in_table
                                && let Some(toggle_url) = self.opts.todo_toggle_url
                            {
                                let idx = self.todo_counter;
                                self.todo_counter += 1;
                                out.push_str("<form class=\"todo-toggle-form\" method=\"post\" action=\"");
                                push_escaped_attr(out, toggle_url);
                                let _ = write!(out, "\"><input type=\"hidden\" name=\"index\" value=\"{idx}\"><button type=\"submit\" class=\"todo-checkbox\" role=\"checkbox\" aria-checked=\"");
                                out.push_str(if done { "true" } else { "false" });
                                out.push_str("\" title=\"Toggle todo\" aria-label=\"Toggle todo\"></button></form>");
                            } else if done {
                                out.push_str("<input type=\"checkbox\" disabled checked>");
                            } else {
                                out.push_str("<input type=\"checkbox\" disabled>");
                            }
                        }
                    }
                    for b in &item.blocks {
                        self.render_block(b, out);
                    }
                    out.push_str("</li>\n");
                }
                out.push_str("</");
                out.push_str(tag);
                out.push_str(">\n");
            }

            Block::LaunchPad { entries } => {
                let prev = self.collect_tags;
                self.collect_tags = false;
                out.push_str("<ul class=\"launchpad\">\n");
                for entry in entries {
                    out.push_str("<li class=\"launchpad__entry\">");
                    self.render_rocket_link(&entry.target, &entry.display, out);
                    if !entry.description.is_empty() {
                        out.push_str(" <span class=\"rocket-desc\">");
                        let desc_spans = parse_inline(&entry.description);
                        self.render_lines(&[desc_spans], out);
                        out.push_str("</span>");
                    }
                    out.push_str("</li>\n");
                }
                out.push_str("</ul>\n");
                self.collect_tags = prev;
            }

            Block::Transclusion(xcl) => {
                self.render_transclusion(xcl, out);
            }

            Block::ImgGallery { layout, entries } => {
                let prev = self.collect_tags;
                self.collect_tags = false;
                let count_cls = if entries.len() == 1 {
                    "img-gallery_one-image"
                } else {
                    "img-gallery_many-images"
                };
                let layout_cls = match layout {
                    ImgLayout::Normal => "img-gallery_layout-normal",
                    ImgLayout::Grid => "img-gallery_layout-grid",
                    ImgLayout::Side => "img-gallery_layout-side",
                };
                out.push_str("<section class=\"img-gallery ");
                out.push_str(count_cls);
                out.push(' ');
                out.push_str(layout_cls);
                out.push_str("\">\n");
                for entry in entries {
                    self.render_img_entry(entry, out);
                }
                out.push_str("</section>\n");
                self.collect_tags = prev;
            }

            Block::Table { caption, rows } => {
                let prev_in_table = self.in_table;
                self.in_table = true;
                out.push_str("<table>\n");
                if !caption.is_empty() {
                    out.push_str("<caption>");
                    push_escaped_text(out, caption);
                    out.push_str("</caption>\n");
                }
                if !rows.is_empty() {
                    out.push_str("<tbody>\n");
                    for row in rows {
                        out.push_str("<tr>");
                        for cell in row {
                            let tag = if cell.is_header { "th" } else { "td" };
                            out.push('<');
                            out.push_str(tag);
                            if cell.colspan > 1 {
                                let _ = write!(out, " colspan=\"{}\"", cell.colspan);
                            }
                            out.push('>');
                            for b in &cell.blocks {
                                self.render_block(b, out);
                            }
                            out.push_str("</");
                            out.push_str(tag);
                            out.push('>');
                        }
                        out.push_str("</tr>\n");
                    }
                    out.push_str("</tbody>\n");
                }
                out.push_str("</table>\n");
                self.in_table = prev_in_table;
            }
        }
    }

    fn render_lines(&mut self, lines: &[Vec<Span<'_>>], out: &mut String) {
        for (idx, line) in lines.iter().enumerate() {
            if idx > 0 {
                out.push_str("<br>\n");
            }
            let mut active = [StyleKind::Italic; 7];
            let mut active_len = 0usize;
            for span in line {
                match span {
                    Span::Text(t) => push_escaped_text(out, t),
                    Span::Code(c) => {
                        out.push_str("<code>");
                        push_escaped_text(out, c);
                        out.push_str("</code>");
                    }
                    Span::StyleToggle(kind) => {
                        if let Some(pos) = active[..active_len].iter().position(|k| k == kind) {
                            for k in active[pos..active_len].iter().rev() {
                                out.push_str(close_style_tag(*k));
                            }
                            for j in (pos + 1)..active_len {
                                let k = active[j];
                                out.push_str(open_style_tag(k));
                                active[j - 1] = k;
                            }
                            active_len -= 1;
                        } else {
                            out.push_str(open_style_tag(*kind));
                            active[active_len] = *kind;
                            active_len += 1;
                        }
                    }
                    Span::Tag(tag) => {
                        if self.collect_tags
                            && let Some(tags) = self.tags.as_deref_mut()
                        {
                            tags.insert(tag.to_string());
                        }
                        if self.opts.hide_internal_links {
                            out.push_str("<span class=\"tag-link\">#");
                            push_escaped_text(out, tag);
                            out.push_str("</span>");
                        } else {
                            out.push_str("<a href=\"");
                            push_escaped_attr(out, &categories::category_url(tag));
                            out.push_str("\" class=\"tag-link\">#");
                            push_escaped_text(out, tag);
                            out.push_str("</a>");
                        }
                    }
                    Span::Link { target, display } => {
                        self.render_link(target, display, "", false, out);
                    }
                }
            }
            for k in active[..active_len].iter().rev() {
                out.push_str(close_style_tag(*k));
            }
        }
    }

    fn render_rocket_link(&mut self, target: &str, display: &str, out: &mut String) {
        self.render_link(target, display, "rocketlink ", !display.is_empty(), out);
    }

    fn render_link_label(&mut self, label: &str, formatted: bool, out: &mut String) {
        if formatted {
            let spans = parse_inline(label);
            self.render_lines(&[spans], out);
        } else {
            push_escaped_text(out, label);
        }
    }

    fn render_link(
        &mut self,
        target: &str,
        display: &str,
        extra_class: &str,
        format_label: bool,
        out: &mut String,
    ) {
        let label = if display.is_empty() { target } else { display };

        if has_url_scheme(target) {
            out.push_str("<a href=\"");
            push_escaped_attr(out, target);
            out.push_str("\" class=\"");
            out.push_str(extra_class);
            out.push_str("wikilink wikilink_external\" rel=\"noopener\">");
            self.render_link_label(label, format_label, out);
            out.push_str("</a>");
            return;
        }

        if let Some((prefix, rest)) = interwiki::split_interwiki(target) {
            match self.opts.interwiki.resolve(prefix, rest) {
                Some(url) => {
                    let host = favicon_host(&url);
                    out.push_str("<a href=\"");
                    push_escaped_attr(out, &url);
                    out.push_str("\" class=\"");
                    out.push_str(extra_class);
                    out.push_str("wikilink wikilink_interwiki");
                    if host.is_some() {
                        out.push_str(" iw-has-favicon");
                    }
                    out.push_str("\" rel=\"noopener\">");
                    if let Some(h) = host {
                        out.push_str("<img class=\"interwiki-favicon\" src=\"https://icon.horse/icon/");
                        push_escaped_attr(out, &h);
                        out.push_str("?fallback=404\" data-fallback-src=\"https://icons.duckduckgo.com/ip3/");
                        push_escaped_attr(out, &h);
                        out.push_str(".ico\" width=\"14\" height=\"14\" alt=\"\" loading=\"lazy\" decoding=\"async\" referrerpolicy=\"no-referrer\">");
                    }
                    self.render_link_label(label, format_label, out);
                    out.push_str("</a>");
                }
                None => {
                    out.push_str("<mark class=\"");
                    out.push_str(extra_class);
                    out.push_str("wikilink wikilink_interwiki wikilink_failed-interwiki\">Invalid interwiki: ");
                    push_escaped_text(out, prefix);
                    out.push_str("</mark>");
                }
            }
            return;
        }

        let local_target = target.strip_prefix('>').unwrap_or(target);
        let local_label = if display.is_empty() {
            local_target
        } else {
            display
        };

        if local_target.starts_with("/_/") {
            if self.opts.hide_internal_links {
                self.emit_shared_span(local_label, format_label, out);
            } else {
                self.emit_anchor(local_target, extra_class, "wikilink", None, local_label, format_label, out);
            }
            return;
        }

        match wikilink::resolve(self.all_pages, self.current_page, local_target) {
            WikiLinkTarget::Resolved { url, .. } => {
                if self.opts.hide_internal_links {
                    self.emit_shared_span(local_label, format_label, out);
                } else {
                    self.emit_anchor(&url, extra_class, "wikilink", None, local_label, format_label, out);
                }
            }
            WikiLinkTarget::Missing { url, target_path } => {
                if (self.asset_exists)(&target_path) || (self.find_media)(&target_path).is_some() {
                    let href = self.rewrite_asset_url(&url);
                    self.emit_anchor(&href, extra_class, "wikilink", None, local_label, format_label, out);
                } else if self.opts.hide_internal_links {
                    self.emit_shared_span(local_label, format_label, out);
                } else {
                    self.emit_anchor(
                        &url,
                        extra_class,
                        "wikilink missing",
                        Some("Page does not exist"),
                        local_label,
                        format_label,
                        out,
                    );
                }
            }
            WikiLinkTarget::Ambiguous {
                search_url,
                candidates,
            } => {
                if self.opts.hide_internal_links {
                    self.emit_shared_span(local_label, format_label, out);
                } else {
                    let title = format!("Ambiguous: {}", candidates.join(", "));
                    self.emit_anchor(
                        &search_url,
                        extra_class,
                        "wikilink ambiguous",
                        Some(&title),
                        local_label,
                        format_label,
                        out,
                    );
                }
            }
        }
    }

    fn render_img_entry(&mut self, entry: &ImgEntry<'_>, out: &mut String) {
        out.push_str("<figure class=\"img-gallery__entry\">");

        let (src_url, link_url, is_missing_local) = if has_url_scheme(&entry.target) {
            (entry.target.to_string(), entry.target.to_string(), false)
        } else if let Some((prefix, rest)) = interwiki::split_interwiki(&entry.target) {
            if let Some(url) = self.opts.interwiki.resolve(prefix, rest) {
                (url.clone(), url, false)
            } else {
                (entry.target.to_string(), entry.target.to_string(), true)
            }
        } else {
            match wikilink::resolve(self.all_pages, self.current_page, &entry.target) {
                WikiLinkTarget::Resolved { url, path } => {
                    if let Some(media) = (self.find_media)(&path) {
                        let murl = self.rewrite_asset_url(&media.url);
                        let lurl = if self.opts.hide_internal_links {
                            murl.clone()
                        } else {
                            url
                        };
                        (murl, lurl, false)
                    } else {
                        let rurl = self.rewrite_asset_url(&url);
                        (rurl.clone(), rurl, false)
                    }
                }
                WikiLinkTarget::Missing { url, target_path } => {
                    if (self.asset_exists)(&target_path) {
                        let rurl = self.rewrite_asset_url(&url);
                        (rurl.clone(), rurl, false)
                    } else if let Some(media) = (self.find_media)(&target_path) {
                        let murl = self.rewrite_asset_url(&media.url);
                        let lurl = if self.opts.hide_internal_links {
                            murl.clone()
                        } else {
                            url
                        };
                        (murl, lurl, false)
                    } else {
                        (url.clone(), url, true)
                    }
                }
                WikiLinkTarget::Ambiguous { search_url, .. } => {
                    (search_url.clone(), search_url, true)
                }
            }
        };

        if is_missing_local {
            if self.opts.hide_internal_links {
                self.emit_shared_span(&entry.target, false, out);
            } else {
                self.emit_anchor(&link_url, "", "wikilink missing", None, &entry.target, false, out);
            }
        } else {
            let kind = media_kind_for_url(&src_url).unwrap_or(MediaKind::Image);
            emit_media_tag(
                kind.as_str(),
                &src_url,
                &link_url,
                &entry.target,
                (!entry.width.is_empty()).then_some(entry.width.as_ref()),
                (!entry.height.is_empty()).then_some(entry.height.as_ref()),
                true,
                out,
            );
        }

        if !entry.description.is_empty() {
            out.push_str("<figcaption>");
            self.render_lines(&entry.description, out);
            out.push_str("</figcaption>");
        }
        out.push_str("</figure>\n");
    }

    fn render_transclusion(&mut self, xcl: &Transclusion<'_>, out: &mut String) {
        if xcl.target.is_empty() {
            out.push_str("<section class=\"transclusion-error\">Missing transclusion target</section>\n");
            return;
        }
        if has_url_scheme(&xcl.target) {
            out.push_str("<section class=\"transclusion-error\">Cannot transclude URL</section>\n");
            return;
        }
        if interwiki::split_interwiki(&xcl.target).is_some() {
            out.push_str("<section class=\"transclusion-error\">Cannot transclude interwiki</section>\n");
            return;
        }

        let (raw_target_path, section_frag) = match xcl.target.split_once('#') {
            Some((p, f)) if !f.trim().is_empty() => (p.trim(), Some(wikilink::slugify_heading(f))),
            _ => (xcl.target.trim(), None),
        };

        match wikilink::resolve(self.all_pages, self.current_page, raw_target_path) {
            WikiLinkTarget::Resolved { url, path } => {
                if self.depth >= MAX_TRANSCLUDE_DEPTH {
                    out.push_str("<section class=\"transclusion-error\">Transclusion depth limit: ");
                    self.render_link(&path, &xcl.target, "", false, out);
                    out.push_str("</section>\n");
                    return;
                }
                if self.visited.iter().any(|v| v == &path) {
                    out.push_str("<section class=\"transclusion-error\">Circular transclusion: ");
                    self.render_link(&path, &xcl.target, "", false, out);
                    out.push_str("</section>\n");
                    return;
                }

                if xcl.selector == TransclusionSelector::Link {
                    let label = if path.is_empty() { "Home" } else { &path };
                    out.push_str("<section class=\"transclusion transclusion-link-only\">");
                    if self.opts.hide_internal_links {
                        out.push_str("<span class=\"shared-internal-link\">");
                        push_escaped_text(out, label);
                        out.push_str("</span>");
                    } else {
                        out.push_str("<a class=\"transclusion-link\" href=\"");
                        push_escaped_attr(out, &url);
                        out.push_str("\">");
                        push_escaped_text(out, label);
                        out.push_str("</a>");
                    }
                    out.push_str("</section>\n");
                    return;
                }

                let include_attachment = section_frag.is_none()
                    && matches!(
                        xcl.selector,
                        TransclusionSelector::Overview
                            | TransclusionSelector::Attachment
                            | TransclusionSelector::Full
                    );
                let media_html = if include_attachment {
                    (self.find_media)(&path).map_or_default(|m| {
                        render_page_media_html(&m, self.opts.shared_asset_prefix)
                    })
                } else {
                    String::new()
                };

                let body_html = if xcl.selector == TransclusionSelector::Attachment {
                    String::new()
                } else if let Some(raw_doc) = (self.read_page)(&path) {
                    self.visited.push(path.clone());
                    let all_blocks = parse_document(&raw_doc);
                    let scoped: Vec<&Block<'_>> = if let Some(ref slug) = section_frag {
                        extract_section_blocks(&all_blocks, slug)
                    } else {
                        all_blocks.iter().collect()
                    };

                    let selected: Vec<&Block<'_>> = match xcl.selector {
                        TransclusionSelector::Full | TransclusionSelector::Text => scoped,
                        TransclusionSelector::Overview | TransclusionSelector::Description => {
                            scoped
                                .into_iter()
                                .find(|b| matches!(b, Block::Paragraph { .. }))
                                .into_iter()
                                .collect()
                        }
                        TransclusionSelector::Attachment | TransclusionSelector::Link => Vec::new(),
                    };

                    let mut inner_out = String::new();
                    let mut inner_slugs = HashMap::new();
                    let mut sub_ctx = RenderCtx {
                        all_pages: self.all_pages,
                        current_page: &path,
                        read_page: self.read_page,
                        find_media: self.find_media,
                        asset_exists: self.asset_exists,
                        opts: RenderOptions {
                            interactive_todos: false,
                            todo_toggle_url: None,
                            ..self.opts
                        },
                        depth: self.depth + 1,
                        in_table: false,
                        collect_tags: false,
                        todo_counter: 0,
                        visited: self.visited,
                        slug_counts: &mut inner_slugs,
                        toc: None,
                        tags: None,
                    };
                    for b in selected {
                        sub_ctx.render_block(b, &mut inner_out);
                    }
                    self.visited.pop();
                    inner_out
                } else {
                    String::new()
                };

                let label = if path.is_empty() { "Home" } else { &path };
                let combined = format!("{media_html}{body_html}");
                self.emit_transclusion_section(xcl, &url, label, &combined, out);
            }
            WikiLinkTarget::Missing { url, target_path } => {
                if let Some(media) = (self.find_media)(&target_path) {
                    let html = render_page_media_html(&media, self.opts.shared_asset_prefix);
                    self.emit_transclusion_section(xcl, &url, &target_path, &html, out);
                    return;
                }
                if (self.asset_exists)(&target_path) {
                    let kind = media_kind_for_url(&url).unwrap_or(MediaKind::Image);
                    let media = PageMedia {
                        name: target_path
                            .rsplit('/')
                            .next()
                            .unwrap_or(&target_path)
                            .to_string(),
                        url: page_url(&target_path),
                        kind: kind.as_str(),
                        size_human: String::new(),
                    };
                    out.push_str(&render_page_media_html(&media, self.opts.shared_asset_prefix));
                    return;
                }
                out.push_str("<section class=\"transclusion-error\">Missing transclusion: ");
                self.render_link(&xcl.target, &xcl.target, "", false, out);
                out.push_str("</section>\n");
            }
            WikiLinkTarget::Ambiguous {
                search_url,
                candidates,
            } => {
                out.push_str("<section class=\"transclusion-error\">Ambiguous transclusion: ");
                if self.opts.hide_internal_links {
                    push_escaped_text(out, &xcl.target);
                } else {
                    out.push_str("<a href=\"");
                    push_escaped_attr(out, &search_url);
                    out.push_str("\" class=\"wikilink ambiguous\" title=\"");
                    push_escaped_attr(out, &candidates.join(", "));
                    out.push_str("\">");
                    push_escaped_text(out, &xcl.target);
                    out.push_str("</a>");
                }
                out.push_str("</section>\n");
            }
        }
    }
}

fn rewrite_shared_url(raw_url: &str, shared_asset_prefix: Option<&str>) -> String {
    if let Some(prefix) = shared_asset_prefix
        && raw_url.starts_with('/')
        && !raw_url.starts_with("//")
        && !raw_url.starts_with("/_/")
    {
        return format!("{prefix}{raw_url}");
    }
    raw_url.to_string()
}

fn next_heading_slug(
    slug_counts: &mut HashMap<String, usize>,
    lines: &[Vec<Span<'_>>],
) -> (String, String) {
    let plain = plain_text_of_lines(lines);
    let base = wikilink::slugify_heading(&plain);
    let slug = if base.is_empty() {
        String::new()
    } else {
        let count = slug_counts.entry(base.clone()).or_insert(0);
        *count += 1;
        if *count == 1 {
            base
        } else {
            format!("{base}-{count}")
        }
    };
    (plain, slug)
}

fn extract_section_blocks<'b, 'a>(blocks: &'b [Block<'a>], target_slug: &str) -> Vec<&'b Block<'a>> {
    let mut slug_counts: HashMap<String, usize> = HashMap::new();
    let mut collecting_level: Option<u8> = None;
    let mut out = Vec::new();

    for b in blocks {
        if let Block::Heading { level, lines } = b {
            let (_, slug) = next_heading_slug(&mut slug_counts, lines);

            if let Some(start_lvl) = collecting_level {
                if *level <= start_lvl {
                    break;
                }
            } else if slug == target_slug {
                collecting_level = Some(*level);
                out.push(b);
                continue;
            }
        }

        if collecting_level.is_some() {
            out.push(b);
        }
    }

    out
}

#[allow(clippy::too_many_arguments)]
fn emit_media_tag(
    kind: &str,
    src_url: &str,
    link_url: &str,
    alt_or_label: &str,
    width: Option<&str>,
    height: Option<&str>,
    lazy: bool,
    out: &mut String,
) {
    let su = escape_attr(src_url);
    let lu = escape_attr(link_url);
    let alt = escape_attr(alt_or_label);
    match kind {
        "image" => {
            out.push_str("<a href=\"");
            out.push_str(&lu);
            out.push_str("\"><img src=\"");
            out.push_str(&su);
            out.push_str("\" alt=\"");
            out.push_str(&alt);
            if lazy {
                out.push_str("\" loading=\"lazy\" decoding=\"async\"");
            } else {
                out.push_str("\" decoding=\"async\"");
            }
            if let Some(w) = width {
                out.push_str(" width=\"");
                push_escaped_attr(out, w);
                out.push('"');
            }
            if let Some(h) = height {
                out.push_str(" height=\"");
                push_escaped_attr(out, h);
                out.push('"');
            }
            out.push_str("></a>");
        }
        "video" => {
            let _ = write!(out, "<video controls preload=\"metadata\" src=\"{su}\"></video>");
        }
        "audio" => {
            let _ = write!(out, "<audio controls preload=\"metadata\" src=\"{su}\"></audio>");
        }
        "pdf" => {
            let _ = write!(
                out,
                "<object data=\"{su}\" type=\"application/pdf\" class=\"pdf-embed\"><a href=\"{su}\">{}</a></object>",
                escape_text(alt_or_label)
            );
        }
        _ => {
            let _ = write!(out, "<a href=\"{su}\">{}</a>", escape_text(alt_or_label));
        }
    }
}

pub fn render_page_media_html(media: &PageMedia, shared_asset_prefix: Option<&str>) -> String {
    let raw_url = rewrite_shared_url(&media.url, shared_asset_prefix);
    let mut out = String::from("<figure class=\"page-media\"><div class=\"page-media-body\">");
    emit_media_tag(media.kind, &raw_url, &raw_url, &media.name, None, None, false, &mut out);
    out.push_str("</div>");
    if !media.size_human.is_empty() {
        let u = escape_attr(&raw_url);
        let _ = write!(
            out,
            "<figcaption class=\"page-media-meta\"><span>{} ({})</span><a href=\"{u}\" download>Download</a></figcaption>",
            escape_text(&media.name),
            escape_text(&media.size_human),
        );
    }
    out.push_str("</figure>\n");
    out
}

fn plain_text_of_lines(lines: &[Vec<Span<'_>>]) -> String {
    let mut buf = String::new();
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            buf.push(' ');
        }
        for span in line {
            match span {
                Span::Text(t) | Span::Code(t) => buf.push_str(t),
                Span::Tag(t) => {
                    buf.push('#');
                    buf.push_str(t);
                }
                Span::Link { target, display } => {
                    buf.push_str(if display.is_empty() { target } else { display });
                }
                Span::StyleToggle(_) => {}
            }
        }
    }
    buf
}

fn open_style_tag(kind: StyleKind) -> &'static str {
    match kind {
        StyleKind::Italic => "<em>",
        StyleKind::Bold => "<strong>",
        StyleKind::Super => "<sup>",
        StyleKind::Sub => "<sub>",
        StyleKind::Mark => "<mark>",
        StyleKind::Strike => "<s>",
        StyleKind::Underline => "<u>",
    }
}

fn close_style_tag(kind: StyleKind) -> &'static str {
    match kind {
        StyleKind::Italic => "</em>",
        StyleKind::Bold => "</strong>",
        StyleKind::Super => "</sup>",
        StyleKind::Sub => "</sub>",
        StyleKind::Mark => "</mark>",
        StyleKind::Strike => "</s>",
        StyleKind::Underline => "</u>",
    }
}

pub fn has_url_scheme(s: &str) -> bool {
    let Some((scheme, rest)) = s.split_once(':') else {
        return false;
    };
    if scheme.is_empty() {
        return false;
    }
    let lower = scheme.to_ascii_lowercase();
    match lower.as_str() {
        "http" | "https" | "gemini" | "gopher" | "ftp" | "irc" | "ircs" | "ssh" | "git" => {
            rest.starts_with("//")
        }
        "mailto" | "tel" | "xmpp" | "magnet" | "news" | "nntp" => !rest.is_empty(),
        _ => false,
    }
}

fn favicon_host(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let (authority, path) = match rest.find(['/', '?', '#']) {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = host_port.split(':').next().unwrap_or("");
    if host.is_empty()
        || !host.contains('.')
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return None;
    }
    let lower_host = host.to_ascii_lowercase();
    let lower_path = path.to_ascii_lowercase();
    // Skip known Gopher/Gemini web gateways so they keep their dedicated protocol icons.
    if lower_host == "gopher.floodgap.com"
        || lower_host == "proxy.vulpes.one"
        || (lower_host == "portal.mozz.us"
            && (lower_path.starts_with("/gopher") || lower_path.starts_with("/gemini")))
        || (lower_host == "fuwn.net" && lower_path.starts_with("/proxy"))
    {
        return None;
    }
    Some(lower_host)
}
