use crate::text::{eq_ignore_case, push_escaped_attr};
use crate::wiki::page_url;

pub fn render_html(all_pages: &[String], current_page: &str) -> String {
    let start = all_pages.iter().position(|p| !p.is_empty()).unwrap_or(all_pages.len());
    let slice = &all_pages[start..];
    if slice.is_empty() {
        return "<p class=\"tree-empty\">No pages yet.</p>".to_string();
    }

    let mut out = String::with_capacity(slice.len() * 88);
    render_slice(slice, 0, current_page, &mut out);
    out
}

fn render_slice(pages: &[String], prefix_len: usize, current_page: &str, out: &mut String) {
    out.push_str("<ul class=\"tree-list\">");

    let mut i = 0;
    while i < pages.len() {
        let first = &pages[i];
        let rest = &first[prefix_len..];
        let seg = rest.split('/').next().unwrap_or(rest);
        let node_path_len = prefix_len + seg.len();
        let node_path = &first[..node_path_len];

        // Find the contiguous run of all entries belonging to this node (exact match + children).
        let mut exists = false;
        let mut child_start = i;
        if first.len() == node_path_len {
            exists = true;
            child_start = i + 1;
        }

        let mut end = child_start;
        while end < pages.len() {
            let p = &pages[end];
            if p.len() > node_path_len
                && p.as_bytes()[node_path_len] == b'/'
                && p.starts_with(node_path)
            {
                end += 1;
            } else {
                break;
            }
        }

        let has_children = end > child_start;
        let is_current = eq_ignore_case(current_page, node_path);
        // Expand ancestor folders from the top level down to (but not past) the current page.
        let is_open = current_page.len() > node_path_len
            && current_page.as_bytes()[node_path_len] == b'/'
            && eq_ignore_case(&current_page[..node_path_len], node_path);

        let link_class = match (is_current, exists) {
            (true, true) => " class=\"tree-link current\"",
            (true, false) => " class=\"tree-link current stub\"",
            (false, true) => " class=\"tree-link\"",
            (false, false) => " class=\"tree-link stub\"",
        };

        out.push_str("<li class=\"tree-item\">");
        if !has_children {
            out.push_str("<a href=\"");
            push_escaped_attr(out, &page_url(node_path));
            out.push('"');
            out.push_str(link_class);
            out.push('>');
            push_escaped_attr(out, seg);
            out.push_str("</a>");
        } else {
            if is_open {
                out.push_str("<details class=\"tree-folder\" open>");
            } else {
                out.push_str("<details class=\"tree-folder\">");
            }
            out.push_str("<summary><a href=\"");
            push_escaped_attr(out, &page_url(node_path));
            out.push('"');
            out.push_str(link_class);
            out.push('>');
            push_escaped_attr(out, seg);
            out.push_str("</a></summary>");
            render_slice(&pages[child_start..end], node_path_len + 1, current_page, out);
            out.push_str("</details>");
        }
        out.push_str("</li>");

        i = end;
    }

    out.push_str("</ul>");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::cmp_path_ignore_case;

    #[test]
    fn renders_adjacent_node_and_children_with_hyphen_sibling() {
        let mut pages = vec![
            "projects-2".to_string(),
            "projects/wiki/ideas".to_string(),
            "projects".to_string(),
            "".to_string(),
        ];
        pages.sort_by(|a, b| cmp_path_ignore_case(a, b));
        let html = render_html(&pages, "projects/wiki/ideas");
        assert!(html.contains("<details class=\"tree-folder\" open><summary><a href=\"/projects\" class=\"tree-link\">projects</a></summary>"));
        assert!(html.contains("<details class=\"tree-folder\" open><summary><a href=\"/projects/wiki\" class=\"tree-link stub\">wiki</a></summary>"));
        assert!(html.contains("<a href=\"/projects/wiki/ideas\" class=\"tree-link current\">ideas</a>"));
        assert!(html.contains("<a href=\"/projects-2\" class=\"tree-link\">projects-2</a>"));

        let mid_html = render_html(&pages, "projects/wiki");
        assert!(mid_html.contains("<details class=\"tree-folder\" open><summary><a href=\"/projects\" class=\"tree-link\">projects</a></summary>"));
        assert!(mid_html.contains("<details class=\"tree-folder\"><summary><a href=\"/projects/wiki\" class=\"tree-link current stub\">wiki</a></summary>"));
    }
}
