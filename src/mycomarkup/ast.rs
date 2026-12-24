use std::borrow::Cow;
use std::ops::Range;

use crate::interwiki::InterwikiTable;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TocEntry {
    pub level: u8,
    pub text: String,
    pub id: String,
}

#[derive(Debug, Clone)]
pub struct RenderedPage {
    pub html: String,
    pub toc: Vec<TocEntry>,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkRef {
    pub kind: RefKind,
    pub target: String,
    pub target_span: Range<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefKind {
    InlineLink,
    RocketLink,
    Transclusion,
    ImgEntry,
}

#[derive(Debug, Clone)]
pub enum Block<'a> {
    Heading {
        level: u8,
        lines: Vec<Vec<Span<'a>>>,
    },
    Paragraph {
        lines: Vec<Vec<Span<'a>>>,
    },
    CodeBlock {
        language: Cow<'a, str>,
        content: Cow<'a, str>,
    },
    Quote {
        blocks: Vec<Block<'a>>,
    },
    ThematicBreak,
    List {
        marker: ListMarker,
        items: Vec<ListItem<'a>>,
    },
    LaunchPad {
        entries: Vec<RocketEntry<'a>>,
    },
    Transclusion(Transclusion<'a>),
    ImgGallery {
        layout: ImgLayout,
        entries: Vec<ImgEntry<'a>>,
    },
    Table {
        caption: Cow<'a, str>,
        rows: Vec<Vec<TableCell<'a>>>,
    },
}

impl Block<'_> {
    pub(crate) fn into_owned(self) -> Block<'static> {
        match self {
            Block::Heading { level, lines } => Block::Heading {
                level,
                lines: lines_into_owned(lines),
            },
            Block::Paragraph { lines } => Block::Paragraph {
                lines: lines_into_owned(lines),
            },
            Block::CodeBlock { language, content } => Block::CodeBlock {
                language: Cow::Owned(language.into_owned()),
                content: Cow::Owned(content.into_owned()),
            },
            Block::Quote { blocks } => Block::Quote {
                blocks: blocks.into_iter().map(Block::into_owned).collect(),
            },
            Block::ThematicBreak => Block::ThematicBreak,
            Block::List { marker, items } => Block::List {
                marker,
                items: items
                    .into_iter()
                    .map(|it| ListItem {
                        marker: it.marker,
                        blocks: it.blocks.into_iter().map(Block::into_owned).collect(),
                    })
                    .collect(),
            },
            Block::LaunchPad { entries } => Block::LaunchPad {
                entries: entries
                    .into_iter()
                    .map(|e| RocketEntry {
                        target: Cow::Owned(e.target.into_owned()),
                        display: Cow::Owned(e.display.into_owned()),
                        description: Cow::Owned(e.description.into_owned()),
                    })
                    .collect(),
            },
            Block::Transclusion(x) => Block::Transclusion(Transclusion {
                target: Cow::Owned(x.target.into_owned()),
                selector: x.selector,
                blend: x.blend,
                no_title: x.no_title,
            }),
            Block::ImgGallery { layout, entries } => Block::ImgGallery {
                layout,
                entries: entries
                    .into_iter()
                    .map(|e| ImgEntry {
                        target: Cow::Owned(e.target.into_owned()),
                        width: Cow::Owned(e.width.into_owned()),
                        height: Cow::Owned(e.height.into_owned()),
                        description: lines_into_owned(e.description),
                    })
                    .collect(),
            },
            Block::Table { caption, rows } => Block::Table {
                caption: Cow::Owned(caption.into_owned()),
                rows: rows
                    .into_iter()
                    .map(|row| {
                        row.into_iter()
                            .map(|c| TableCell {
                                is_header: c.is_header,
                                colspan: c.colspan,
                                blocks: c.blocks.into_iter().map(Block::into_owned).collect(),
                            })
                            .collect()
                    })
                    .collect(),
            },
        }
    }
}

pub(crate) fn lines_into_owned(lines: Vec<Vec<Span<'_>>>) -> Vec<Vec<Span<'static>>> {
    lines
        .into_iter()
        .map(|l| l.into_iter().map(Span::into_owned).collect())
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListMarker {
    Unordered,
    Ordered,
    Todo,
    TodoDone,
}

impl ListMarker {
    pub fn same_parent(self, other: Self) -> bool {
        matches!(
            (self, other),
            (ListMarker::Ordered, ListMarker::Ordered)
                | (
                    ListMarker::Unordered | ListMarker::Todo | ListMarker::TodoDone,
                    ListMarker::Unordered | ListMarker::Todo | ListMarker::TodoDone
                )
        )
    }
}

#[derive(Debug, Clone)]
pub struct ListItem<'a> {
    pub marker: ListMarker,
    pub blocks: Vec<Block<'a>>,
}

#[derive(Debug, Clone)]
pub struct RocketEntry<'a> {
    pub target: Cow<'a, str>,
    pub display: Cow<'a, str>,
    pub description: Cow<'a, str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransclusionSelector {
    Overview,
    Attachment,
    Description,
    Text,
    Full,
    Link,
}

#[derive(Debug, Clone)]
pub struct Transclusion<'a> {
    pub target: Cow<'a, str>,
    pub selector: TransclusionSelector,
    pub blend: bool,
    pub no_title: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImgLayout {
    Normal,
    Grid,
    Side,
}

#[derive(Debug, Clone)]
pub struct ImgEntry<'a> {
    pub target: Cow<'a, str>,
    pub width: Cow<'a, str>,
    pub height: Cow<'a, str>,
    pub description: Vec<Vec<Span<'a>>>,
}

#[derive(Debug, Clone)]
pub struct TableCell<'a> {
    pub is_header: bool,
    pub colspan: usize,
    pub blocks: Vec<Block<'a>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StyleKind {
    Italic,
    Bold,
    Super,
    Sub,
    Mark,
    Strike,
    Underline,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Span<'a> {
    Text(Cow<'a, str>),
    Code(Cow<'a, str>),
    StyleToggle(StyleKind),
    Tag(Cow<'a, str>),
    Link {
        target: Cow<'a, str>,
        display: Cow<'a, str>,
    },
}

impl Span<'_> {
    pub(crate) fn into_owned(self) -> Span<'static> {
        match self {
            Span::Text(s) => Span::Text(Cow::Owned(s.into_owned())),
            Span::Code(s) => Span::Code(Cow::Owned(s.into_owned())),
            Span::StyleToggle(k) => Span::StyleToggle(k),
            Span::Tag(s) => Span::Tag(Cow::Owned(s.into_owned())),
            Span::Link { target, display } => Span::Link {
                target: Cow::Owned(target.into_owned()),
                display: Cow::Owned(display.into_owned()),
            },
        }
    }
}

#[derive(Clone, Copy)]
pub struct RenderOptions<'a> {
    pub interwiki: &'a InterwikiTable,
    pub interactive_todos: bool,
    pub todo_toggle_url: Option<&'a str>,
    pub shared_asset_prefix: Option<&'a str>,
    pub hide_internal_links: bool,
}
