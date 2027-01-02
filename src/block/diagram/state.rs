use std::collections::HashMap;

use merman::model::families::state::{StateDiagramModel, StateNode};
use serde::Deserialize;

use super::paint::{Paint, Role};
use super::{
    Color, Draft, Edge, Head, LINE_HEIGHT, Node, Placed, Point, Rect, Stroke, TEXT, Xy,
    border_toward, smooth, stroke,
};

#[derive(Deserialize)]
pub(super) struct Layout {
    nodes: Vec<LaidNode>,
    edges: Vec<LaidEdge>,
    clusters: Vec<Cluster>,
}

#[derive(Deserialize)]
struct LaidNode {
    id: String,
    #[serde(flatten)]
    around: Placed,
}

#[derive(Deserialize)]
struct LaidEdge {
    id: String,
    points: Vec<Xy>,
    label: Option<Placed>,
}

/// A composite state, a region of one, or the box that the layout puts around a note.
#[derive(Deserialize)]
struct Cluster {
    id: String,
    #[serde(flatten)]
    around: Placed,
    title: String,
    title_label: Placed,
}

/// `source` as merman can lay it out. It lays out a composite state with nothing in it 1px high,
/// so such bodies go, which makes it an ordinary state under the same description. It drops a
/// class that a `state` declaration gives with `:::`, and draws a named state wrong, so each is
/// given by a `class` statement instead.
pub(super) fn prepared(source: &str) -> String {
    let mut kept = String::new();
    let mut classes = String::new();
    let mut rest = source;
    let mut in_note = false;
    while !rest.is_empty() {
        let end = rest.find('\n').map_or(rest.len(), |at| at + 1);
        let line = rest[..end].trim();
        if in_note {
            in_note = !line.eq_ignore_ascii_case("end note");
        } else if line.starts_with("note ") {
            // Without a text on its line, the note goes on until `end note`.
            in_note = !line.replace(":::", "").contains([':', '"']);
        } else if line.starts_with("state ") {
            let code = &rest[..end];
            let (mut quoted, mut class, mut brace) = (false, None, None);
            for (at, c) in code.char_indices() {
                quoted ^= c == '"';
                if c == '{' && !quoted {
                    brace = Some(at);
                    break;
                }
                if !quoted && class.is_none() && code[at..].starts_with(":::") {
                    class = Some(at);
                }
            }
            let head_end = brace.unwrap_or(end);
            let mut head = code[..head_end].to_string();
            if let Some(at) = class
                && let Some(id) = code[..at].split_whitespace().last()
            {
                let name: String = code[at + 3..]
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
                    .collect();
                classes.push_str(&format!("\nclass {id} {name}"));
                head.replace_range(at..at + 3 + name.len(), "");
            }
            if let Some(brace) = brace
                && let Some(after) = after_empty_body(&rest[brace + 1..])
            {
                kept.push_str(head.trim_end());
                rest = after;
            } else {
                kept.push_str(&head);
                kept.push_str(&code[head_end..]);
                rest = &rest[end..];
            }
            continue;
        }
        kept.push_str(&rest[..end]);
        rest = &rest[end..];
    }
    with_loops_joined(kept + &classes)
}

/// The layout keeps the label of only one transition of a state to itself, so the last of them
/// gets the labels of all.
fn with_loops_joined(source: String) -> String {
    let mut lines: Vec<String> = source.split('\n').map(str::to_string).collect();
    let mut loops: HashMap<String, (usize, String)> = HashMap::new();
    for index in 0..lines.len() {
        let Some((from, after)) = lines[index].split_once("-->") else {
            continue;
        };
        // The colon ahead of the label, which is none of a `:::`.
        let Some(colon) = after.replace(":::", "   ").find(':') else {
            continue;
        };
        let (to, label) = (&after[..colon], after[colon + 1..].trim());
        let state = |end: &str| end.split(":::").next().unwrap_or(end).trim().to_string();
        let name = state(from);
        if name != state(to) || label.is_empty() {
            continue;
        }
        let transition = format!("{from}-->{to}");
        let mut joined = label.to_string();
        if let Some((earlier, labels)) = loops.remove(&name) {
            lines[earlier].clear();
            joined = format!("{labels}<br/>{joined}");
        }
        lines[index] = format!("{transition}: {joined}");
        loops.insert(name, (index, joined));
    }
    lines.join("\n")
}

/// What follows the closing brace, if only comments and a direction come before it.
fn after_empty_body(body: &str) -> Option<&str> {
    let mut body = body.trim_start();
    while body.starts_with("%%") || body.starts_with("direction ") {
        body = body.split_once('\n')?.1.trim_start();
    }
    body.strip_prefix('}')
}

pub(super) fn draw(draft: &mut Draft, layout: &Layout, model: &StateDiagramModel) {
    let nodes: HashMap<&str, &StateNode> = model.nodes.iter().map(|n| (n.id.as_str(), n)).collect();

    // A composite state holds smaller ones, which must stay in sight.
    let mut clusters: Vec<&Cluster> = layout.clusters.iter().collect();
    clusters.sort_by(|a, b| {
        (b.around.width * b.around.height).total_cmp(&(a.around.width * a.around.height))
    });
    for cluster in clusters {
        let Some(node) = nodes.get(cluster.id.as_str()) else {
            continue;
        };
        let bounds = cluster.around.around_middle();
        match node.shape.as_str() {
            "noteGroup" => {}
            "divider" => {
                let line = Stroke {
                    color: Color::Border,
                    width: 1.0,
                    dashed: true,
                };
                draft.rect(bounds, 0.0, None, Some(line));
            }
            _ => {
                add_node(draft, node, bounds);
                // A whole box of the focus color would hide the lines in it, so its border
                // carries the focus.
                let paint = paint(node);
                let (fill, border, width, ink) = match paint.fill {
                    Color::Primary => (Color::MutedBackground, Color::Primary, 3.0, Color::Muted),
                    Color::Background => (Color::MutedBackground, Color::Border, 1.0, Color::Muted),
                    fill => (fill, paint.border, 1.0, paint.ink),
                };
                draft.rect(bounds, 4.0, Some(fill), stroke(border, width));
                let title = cluster.title_label;
                draft.label(
                    (title.x, title.y),
                    &cluster.title,
                    title.width,
                    LINE_HEIGHT,
                    ink,
                );
            }
        }
    }

    let mut labels = Vec::new();
    for laid in &layout.edges {
        let Some(edge) = model.edges.iter().find(|e| e.id == laid.id) else {
            continue;
        };
        let mut points: Vec<Point> = laid.points.iter().map(|p| (p.x, p.y)).collect();
        // The layout can leave a loop beside its state. Bring its ends onto the border.
        if edge.start == edge.end
            && points.len() > 1
            && let Some(state) = layout.nodes.iter().find(|n| n.id == edge.start)
        {
            let bounds = state.around.around_middle();
            let last = points.len() - 1;
            for (end, next) in [(0, 1), (last, last - 1)] {
                points[end] = border_toward(bounds.middle(), points[next], |ray| bounds.reach(ray));
            }
        }
        draft.scene.edges.push(Edge {
            from: edge.start.clone(),
            to: edge.end.clone(),
            points: points.clone(),
        });
        let n = points.len();
        if n < 2 {
            continue;
        }
        let to_note = edge.classes.contains("note-edge");
        let line = Stroke {
            color: Color::Muted,
            width: 1.5,
            dashed: to_note,
        };
        draft.path(smooth(&points), None, Some(line));
        if !to_note {
            draft.head(Head::Point, points[n - 2], points[n - 1], Color::Muted);
        }
        if let Some(at) = laid.label
            && !edge.label.is_empty()
        {
            labels.push((at, &edge.label));
        }
    }

    for laid in &layout.nodes {
        let Some(node) = nodes.get(laid.id.as_str()).filter(|n| !n.is_group) else {
            continue;
        };
        let bounds = laid.around.around_middle();
        add_node(draft, node, bounds);
        draw_state(draft, node, bounds);
    }

    // Over the nodes, as mermaid has them.
    for (at, text) in labels {
        draft.edge_label(at, text, TEXT);
    }
}

fn add_node(draft: &mut Draft, node: &StateNode, bounds: Rect) {
    draft.scene.nodes.push(Node {
        id: node.id.clone(),
        bounds,
    });
}

fn paint(node: &StateNode) -> Paint {
    let styles = node.css_compiled_styles.iter().chain(&node.css_styles);
    Paint::of(
        Role::Plain,
        node.css_classes.split_whitespace(),
        styles.map(String::as_str),
    )
}

/// A state that holds no others, a note, or a dot, diamond or bar between transitions.
fn draw_state(draft: &mut Draft, node: &StateNode, bounds: Rect) {
    let Rect {
        x,
        y,
        width,
        height,
    } = bounds;
    let middle = (x + width / 2.0, y + height / 2.0);
    let paint = paint(node);
    let border = stroke(paint.border, 1.5);
    let label = node.label.as_ref().and_then(|l| l.as_str()).unwrap_or("");
    match node.shape.as_str() {
        "stateStart" => draft.circle(middle, width / 2.0, Some(Color::Foreground), None),
        "stateEnd" => {
            let ring = stroke(Color::Foreground, 1.5);
            draft.circle(middle, width / 2.0, Some(Color::Background), ring);
            draft.circle(middle, width / 4.0, Some(Color::Foreground), None);
        }
        "fork" | "join" => draft.rect(bounds, 2.0, Some(Color::Foreground), None),
        "choice" => {
            let corners = [
                (middle.0, y),
                (x + width, middle.1),
                (middle.0, y + height),
                (x, middle.1),
            ];
            draft.polygon(&corners, Some(paint.fill), border);
        }
        "note" => {
            let edge = stroke(Color::Border, 1.0);
            draft.rect(bounds, 0.0, Some(Color::Note), edge);
            draft.label(middle, label, width - 16.0, LINE_HEIGHT, Color::Foreground);
        }
        // Its first description is the title, over a line, and the others are below.
        "rectWithTitle" => {
            draft.rect(bounds, 5.0, Some(paint.fill), border);
            let title = draft.wrap(label, width - 8.0);
            let rule = y + 8.5 + title.len() as f64 * LINE_HEIGHT;
            let first = (middle.0, y + 4.0 + LINE_HEIGHT / 2.0);
            draft.paragraph(&title, first, LINE_HEIGHT, paint.ink);
            draft.polyline(&[(x, rule), (x + width, rule)], stroke(paint.border, 1.0));
            let body: Vec<String> = node
                .description
                .iter()
                .flatten()
                .flat_map(|text| draft.wrap(text, width - 8.0))
                .collect();
            let first = (middle.0, rule + 4.5 + LINE_HEIGHT / 2.0);
            draft.paragraph(&body, first, LINE_HEIGHT, paint.ink);
        }
        _ => {
            draft.rect(bounds, 5.0, Some(paint.fill), border);
            draft.label(middle, label, width - 8.0, LINE_HEIGHT, paint.ink);
        }
    }
}
