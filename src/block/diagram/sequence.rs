use std::collections::HashMap;

use merman::model::families::sequence::{
    LINETYPE_AUTONUMBER, LINETYPE_BIDIRECTIONAL_DOTTED, LINETYPE_BIDIRECTIONAL_SOLID,
    LINETYPE_DOTTED, LINETYPE_DOTTED_CROSS, LINETYPE_DOTTED_OPEN, LINETYPE_DOTTED_POINT,
    LINETYPE_SOLID, LINETYPE_SOLID_CROSS, LINETYPE_SOLID_POINT, SequenceDiagramModel,
    SequenceMessage,
};
use serde::Deserialize;

use super::{
    Align, Color, Command, Draft, Edge, Head, Node, Placed, Rect, Stroke, TEXT, Xy, stroke,
};

const LINE_HEIGHT: f64 = TEXT * 1.2;

#[derive(Deserialize)]
pub(super) struct Layout {
    nodes: Vec<LaidNode>,
    edges: Vec<LaidEdge>,
    #[serde(default)]
    frames: Vec<Frame>,
    #[serde(default)]
    activations: Vec<Placed>,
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
    label: Option<Xy>,
}

/// A `loop`, `alt` and the like.
#[derive(Deserialize)]
struct Frame {
    #[serde(flatten)]
    corner: Placed,
    kind: String,
    label: Option<String>,
    #[serde(default)]
    sections: Vec<Section>,
}

#[derive(Deserialize)]
struct Section {
    y: f64,
    label: Option<String>,
}

pub(super) fn draw(draft: &mut Draft, layout: &Layout, model: &SequenceDiagramModel) {
    let messages: HashMap<&str, &SequenceMessage> =
        model.messages.iter().map(|m| (m.id.as_str(), m)).collect();
    for edge in &layout.edges {
        if edge.id.starts_with("lifeline-") {
            let points: Vec<_> = edge.points.iter().map(|p| (p.x, p.y)).collect();
            draft.polyline(&points, stroke(Color::Border, 1.0));
        }
    }
    for frame in &layout.frames {
        frame.draw(draft);
    }
    for activation in &layout.activations {
        draft.rect(
            activation.at_corner(),
            0.0,
            Some(Color::MutedBackground),
            stroke(Color::Muted, 1.0),
        );
    }

    let numbered = model
        .messages
        .iter()
        .any(|m| m.message_type == LINETYPE_AUTONUMBER);
    let mut number = 0;
    for edge in &layout.edges {
        let Some(message) = edge.id.strip_prefix("msg-").and_then(|id| messages.get(id)) else {
            continue;
        };
        let (Some(from_actor), Some(to_actor), [first, .., last]) =
            (&message.from, &message.to, &edge.points[..])
        else {
            continue;
        };
        let kind = message.message_type;
        let dashed = [
            LINETYPE_DOTTED,
            LINETYPE_DOTTED_CROSS,
            LINETYPE_DOTTED_OPEN,
            LINETYPE_DOTTED_POINT,
            LINETYPE_BIDIRECTIONAL_DOTTED,
        ]
        .contains(&kind);
        let line = Some(Stroke {
            color: Color::Foreground,
            width: 1.3,
            dashed,
        });
        let head = match kind {
            LINETYPE_SOLID
            | LINETYPE_DOTTED
            | LINETYPE_BIDIRECTIONAL_SOLID
            | LINETYPE_BIDIRECTIONAL_DOTTED => Some(Head::Point),
            LINETYPE_SOLID_CROSS | LINETYPE_DOTTED_CROSS => Some(Head::Cross),
            LINETYPE_SOLID_POINT | LINETYPE_DOTTED_POINT => Some(Head::Open),
            _ => None,
        };
        let lines = draft.wrap(message.message.as_text(), f64::INFINITY);
        let (mut from, mut to) = ((first.x, first.y), (last.x, last.y));
        // Where the arrow comes from, for the direction of its head.
        let mut behind = from;
        if from_actor == to_actor {
            // The layout gives one point twice for a message to itself. The loop is ours.
            // Its place also leaves no room for more than one line above it.
            let lower = (lines.len() - 1) as f64 * LINE_HEIGHT;
            from.1 += lower - 10.0;
            to.1 += lower + 10.0;
            behind = (to.0 + 30.0, to.1 + 6.0);
            let out = Command::Cubic {
                control1: (from.0 + 55.0, from.1 - 10.0),
                control2: (to.0 + 55.0, to.1 + 10.0),
                to,
            };
            draft.path(vec![Command::Move(from), out], None, line);
        } else {
            draft.polyline(&[from, to], line);
        }
        draft.scene.edges.push(Edge {
            from: from_actor.clone(),
            to: to_actor.clone(),
            points: vec![from, to],
        });
        if let Some(head) = head {
            draft.head(head, behind, to, Color::Foreground);
        }
        if [LINETYPE_BIDIRECTIONAL_SOLID, LINETYPE_BIDIRECTIONAL_DOTTED].contains(&kind) {
            draft.head(Head::Point, to, from, Color::Foreground);
        }
        number += 1;
        if numbered {
            draft.circle(from, 9.0, Some(Color::Primary), None);
            let number = number.to_string();
            draft.line_of_text(from, &number, 11.0, Color::PrimaryForeground, Align::Center);
        }
        if let Some(at) = edge.label {
            // The layout places the first line, and leaves room below it for the others.
            draft.paragraph(&lines, (at.x, at.y), LINE_HEIGHT, Color::Foreground);
        }
    }

    for laid in &layout.nodes {
        let bounds = laid.around.around_middle();
        let Placed { x, y, width, .. } = laid.around;
        if let Some(note) = laid
            .id
            .strip_prefix("note-")
            .and_then(|id| messages.get(id))
        {
            draft.rect(bounds, 2.0, Some(Color::Note), stroke(Color::Border, 1.0));
            let text = note.message.as_text();
            draft.label((x, y), text, width - 8.0, LINE_HEIGHT, Color::Foreground);
            continue;
        }
        let top = laid.id.strip_prefix("actor-top-");
        let Some(id) = top.or_else(|| laid.id.strip_prefix("actor-bottom-")) else {
            continue;
        };
        let Some(actor) = model.actors.get(id) else {
            continue;
        };
        if top.is_some() {
            draft.scene.nodes.push(Node {
                id: id.to_string(),
                bounds,
            });
        }
        let border = stroke(Color::Primary, 1.5);
        let text_middle = if actor.actor_type == "actor" {
            // A stick figure over its name.
            let head = bounds.y;
            draft.circle((x, head + 12.0), 9.0, Some(Color::Background), border);
            for limb in [
                [(x, head + 21.0), (x, head + 42.0)],
                [(x - 15.0, head + 29.0), (x + 15.0, head + 29.0)],
                [(x, head + 42.0), (x - 12.0, head + 54.0)],
                [(x, head + 42.0), (x + 12.0, head + 54.0)],
            ] {
                draft.polyline(&limb, border);
            }
            // Over the lifeline, which would otherwise cross the name.
            let name = Rect {
                x: x - 30.0,
                y: bounds.y + bounds.height - 19.0,
                width: 60.0,
                height: 19.0,
            };
            draft.rect(name, 0.0, Some(Color::Background), None);
            name.y + name.height / 2.0
        } else {
            draft.rect(bounds, 6.0, Some(Color::MutedBackground), border);
            y
        };
        draft.label(
            (x, text_middle),
            &actor.description,
            width - 8.0,
            LINE_HEIGHT,
            Color::Foreground,
        );
    }
}

impl Frame {
    fn draw(&self, draft: &mut Draft) {
        let frame = self.corner.at_corner();
        let border = stroke(Color::Border, 1.5);
        draft.rect(frame, 4.0, None, border);
        let tab = Rect {
            width: (draft.measure)(&self.kind, 13.0, false) + 16.0,
            height: 20.0,
            ..frame
        };
        draft.rect(tab, 0.0, Some(Color::MutedBackground), border);
        let middle = (tab.x + tab.width / 2.0, tab.y + 10.0);
        draft.line_of_text(middle, &self.kind, 13.0, Color::Foreground, Align::Center);
        let condition = |draft: &mut Draft, middle, label: &Option<String>| {
            if let Some(label) = label.as_deref().filter(|label| !label.is_empty()) {
                let text = format!("[{label}]");
                draft.line_of_text(middle, &text, 14.0, Color::Muted, Align::Center);
            }
        };
        let middle = (frame.x + (frame.width + tab.width) / 2.0, frame.y + 11.0);
        condition(draft, middle, &self.label);
        for section in &self.sections {
            let line = border.map(|border| Stroke {
                dashed: true,
                ..border
            });
            draft.polyline(
                &[(frame.x, section.y), (frame.x + frame.width, section.y)],
                line,
            );
            let middle = (frame.x + frame.width / 2.0, section.y + 11.0);
            condition(draft, middle, &section.label);
        }
    }
}
