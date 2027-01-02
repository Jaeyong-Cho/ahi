use merman::model::families::er::{ErDiagramModel, ErEntity};
use serde::Deserialize;

use super::paint::{Paint, Role};
use super::{
    Align, Cluster, Color, Draft, Edge, LINE_HEIGHT, Node, Placed, Point, Rect, Stroke, TEXT, Xy,
    smooth, stroke,
};

/// The size that the layout measures the name of a relationship at.
const LABEL: f64 = 14.0;

#[derive(Deserialize)]
pub(super) struct Layout {
    #[serde(default)]
    clusters: Vec<Cluster>,
    nodes: Vec<Entity>,
    edges: Vec<Relationship>,
}

/// A line of a relationship. One of an entity to itself has three of them, end to end.
#[derive(Deserialize)]
struct Relationship {
    id: String,
    points: Vec<Xy>,
    label: Option<Placed>,
    /// The count at each end, such as `ZERO_OR_MORE_END`.
    start_marker: Option<String>,
    end_marker: Option<String>,
    stroke_dasharray: Option<String>,
}

/// The box of an entity, around its middle.
#[derive(Deserialize)]
struct Entity {
    id: String,
    #[serde(flatten)]
    around: Placed,
}

pub(super) fn draw(draft: &mut Draft, layout: &Layout, model: &ErDiagramModel) {
    draft.clusters(&layout.clusters);

    // A relationship can end on a subgraph, which keeps its id.
    let name = |id: &str| {
        let entity = model.entities.iter().find(|(_, e)| e.id == id);
        entity.map_or(id, |(name, _)| name.as_str()).to_string()
    };
    let mut labels = Vec::new();
    for laid in &layout.edges {
        // `er-rel-3`, or `er-rel-3-cyclic-0` for a part of one to itself.
        let Some(relationship) = laid
            .id
            .strip_prefix("er-rel-")
            .and_then(|rest| rest.split('-').next()?.parse::<usize>().ok())
            .and_then(|index| model.relationships.get(index))
        else {
            continue;
        };
        let points: Vec<Point> = laid.points.iter().map(|p| (p.x, p.y)).collect();
        draft.scene.edges.push(Edge {
            from: name(&relationship.entity_a),
            to: name(&relationship.entity_b),
            points: points.clone(),
        });
        if points.len() < 2 {
            continue;
        }
        let line = Stroke {
            color: Color::Muted,
            width: 1.5,
            dashed: laid.stroke_dasharray.is_some(),
        };
        draft.path(smooth(&points), None, Some(line));
        let n = points.len();
        for (marker, from, tip) in [
            (&laid.start_marker, points[1], points[0]),
            (&laid.end_marker, points[n - 2], points[n - 1]),
        ] {
            if let Some(marker) = marker {
                draw_count(draft, marker, from, tip);
            }
        }
        if let Some(at) = laid.label
            && !relationship.role_a.is_empty()
        {
            labels.push((at, &relationship.role_a));
        }
    }
    for laid in &layout.nodes {
        // The layout has nodes of its own, such as those that a relationship to itself bends at.
        let Some((name, entity)) = model.entities.iter().find(|(_, e)| e.id == laid.id) else {
            continue;
        };
        let bounds = laid.around.around_middle();
        draft.scene.nodes.push(Node {
            id: name.clone(),
            bounds,
        });
        draw_entity(draft, bounds, entity, paint(entity, model));
    }

    // Over the lines and the entities, as mermaid has them.
    for (at, text) in labels {
        let behind = Rect {
            x: at.x - at.width / 2.0 - 2.0,
            y: at.y - at.height / 2.0,
            width: at.width + 4.0,
            height: at.height,
        };
        draft.rect(behind, 2.0, Some(Color::Background), None);
        // `wrap` measures at the size of the other text.
        let lines = draft.wrap(text, at.width * TEXT / LABEL);
        let above = (lines.len() as f64 - 1.0) / 2.0 * LABEL * 1.5;
        for (index, line) in lines.iter().enumerate() {
            let middle = (at.x, at.y - above + index as f64 * LABEL * 1.5);
            draft.line_of_text(middle, line, LABEL, Color::Muted, Align::Center);
        }
    }
}

/// The crow's foot mark of the end of a line that reaches `tip` from the direction of `from`.
fn draw_count(draft: &mut Draft, marker: &str, from: Point, tip: Point) {
    let (dx, dy) = (tip.0 - from.0, tip.1 - from.1);
    let length = dx.hypot(dy).max(0.001);
    let (x, y) = (dx / length, dy / length);
    let at = |back: f64, side: f64| (tip.0 - x * back - y * side, tip.1 - y * back + x * side);
    let line = stroke(Color::Muted, 1.5);
    let bar = |draft: &mut Draft, back| draft.polyline(&[at(back, 7.0), at(back, -7.0)], line);
    let toes = |draft: &mut Draft| {
        for side in [8.0, 0.0, -8.0] {
            draft.polyline(&[at(12.0, 0.0), at(0.0, side)], line);
        }
    };
    let none = |draft: &mut Draft, back| {
        draft.circle(at(back, 0.0), 5.0, Some(Color::Background), line);
    };
    match marker.trim_end_matches("_START").trim_end_matches("_END") {
        "ONLY_ONE" => {
            bar(draft, 7.0);
            bar(draft, 13.0);
        }
        "ZERO_OR_ONE" => {
            bar(draft, 7.0);
            none(draft, 17.0);
        }
        "ONE_OR_MORE" => {
            toes(draft);
            bar(draft, 17.0);
        }
        "ZERO_OR_MORE" => {
            toes(draft);
            none(draft, 18.0);
        }
        _ => {}
    }
}

fn paint(entity: &ErEntity, model: &ErDiagramModel) -> Paint {
    let classes = entity.css_classes.split_whitespace();
    let styles = classes
        .clone()
        .filter_map(|class| model.classes.get(class))
        .flat_map(|class| class.styles.iter().chain(&class.text_styles))
        .chain(&entity.css_styles);
    Paint::of(Role::Plain, classes, styles.map(String::as_str))
}

/// The name over a table of the attributes: type, name, keys and comment.
fn draw_entity(draft: &mut Draft, bounds: Rect, entity: &ErEntity, paint: Paint) {
    let Rect {
        x,
        y,
        width,
        height,
    } = bounds;
    // The focus fills the name alone, to keep the attributes easy to read.
    let (fill, ink, border) = match paint.fill {
        Color::Primary => (Color::Background, Color::Foreground, Color::Primary),
        fill => (fill, paint.ink, paint.border),
    };
    let name = match entity.alias.as_str() {
        "" => &entity.label,
        alias => alias,
    };
    draft.rect(bounds, 0.0, Some(paint.fill), stroke(border, 1.5));
    let rows = &entity.attributes;
    let row = height / (rows.len() + 1) as f64;
    let header = if rows.is_empty() { height } else { row };
    let middle = (x + width / 2.0, y + header / 2.0);
    draft.label(middle, name, width, LINE_HEIGHT, paint.ink);
    if rows.is_empty() {
        return;
    }

    let body = Rect {
        y: y + row,
        height: height - row,
        ..bounds
    };
    draft.rect(body, 0.0, Some(fill), None);
    let cells: Vec<[String; 4]> = rows
        .iter()
        .map(|a| {
            [
                a.ty.clone(),
                a.name.clone(),
                a.keys.join(", "),
                a.comment.clone(),
            ]
        })
        .collect();
    // The widest of each column, none for one that no attribute fills.
    let widest: [f64; 4] = std::array::from_fn(|column| {
        cells
            .iter()
            .map(|cell| (draft.measure)(&cell[column], TEXT, false))
            .fold(0.0, f64::max)
    });
    let columns = widest.iter().filter(|&&w| w > 0.0).count();
    let spare = (width - widest.iter().sum::<f64>()) / columns as f64;
    for (index, cell) in cells.iter().enumerate() {
        let top = y + (index + 1) as f64 * row;
        draft.polyline(&[(x, top), (x + width, top)], stroke(border, 1.0));
        let mut left = x;
        for (column, text) in cell.iter().enumerate() {
            if widest[column] == 0.0 {
                continue;
            }
            if left > x {
                draft.polyline(&[(left, top), (left, top + row)], stroke(border, 1.0));
            }
            if !text.is_empty() {
                let at = (left + spare / 2.0, top + row / 2.0);
                draft.line_of_text(at, text, TEXT, ink, Align::Left);
            }
            left += widest[column] + spare;
        }
    }
    draft.rect(bounds, 0.0, None, stroke(border, 1.5));
}
