//! The Blocks of a Reply, and what is in them. Independent of GPUI.

pub mod diagram;
pub mod layers;
pub mod mockup;

use markdown::{ParseOptions, mdast::Node};

/// A visual element of a Reply, written as a fenced block of its kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    /// A mermaid diagram. Until its fence is `closed`, the Agent is still writing it.
    Diagram { source: String, closed: bool },
    /// A proposed screen as JSON, which [`mockup::parse`] reads.
    Mockup { source: String, closed: bool },
    /// The layers of a system as JSON, which [`layers::parse`] reads.
    Layers { source: String, closed: bool },
}

impl Block {
    /// The Block of a fenced block in the language `lang` with the content `code`, written as
    /// `fence`, fence lines included. `None` when it is an ordinary code block.
    pub fn from_fence(lang: Option<&str>, code: &str, fence: &str) -> Option<Self> {
        let (source, closed) = (code.to_string(), is_closed(fence));
        match lang? {
            "mermaid" => Some(Self::Diagram { source, closed }),
            "mockup" => Some(Self::Mockup { source, closed }),
            "layers" => Some(Self::Layers { source, closed }),
            _ => None,
        }
    }
}

/// Whether the last line of `fence` closes its first one.
fn is_closed(fence: &str) -> bool {
    let Some(mark @ ('`' | '~')) = fence.chars().next() else {
        return false;
    };
    let opened = fence.chars().take_while(|&c| c == mark).count();
    let Some((_, last)) = fence.trim_end().rsplit_once('\n') else {
        return false;
    };
    // A fence in a quote carries its `>` on every line.
    let last = last.trim_start_matches(['>', ' ', '\t']);
    last.len() >= opened && last.chars().all(|c| c == mark)
}

/// The Blocks of the Markdown of a Reply, in order.
pub fn blocks(markdown: &str) -> Vec<Block> {
    fn walk(node: &Node, markdown: &str, found: &mut Vec<Block>) {
        if let Node::Code(code) = node
            && let Some(position) = &code.position
            && let Some(fence) = markdown.get(position.start.offset..position.end.offset)
        {
            found.extend(Block::from_fence(code.lang.as_deref(), &code.value, fence));
        }
        for child in node.children().into_iter().flatten() {
            walk(child, markdown, found);
        }
    }
    let mut found = Vec::new();
    // Only MDX, which is off, makes parsing fail.
    if let Ok(tree) = markdown::to_mdast(markdown, &ParseOptions::gfm()) {
        walk(&tree, markdown, &mut found);
    }
    found
}

/// For each Mockup of `replies` that cannot be read, in order: which one of all of theirs it is,
/// and where in it and why. A fence left open counts as ended with its Reply.
pub fn unreadable_mockups<'a>(replies: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    replies
        .into_iter()
        .flat_map(blocks)
        .filter_map(|block| match block {
            Block::Mockup { source, .. } => Some(source),
            Block::Diagram { .. } | Block::Layers { .. } => None,
        })
        .zip(1..)
        .filter_map(|(source, number)| {
            let why = mockup::parse(&source).err()?;
            Some(format!("Mockup {number}: {why}"))
        })
        .collect()
}
