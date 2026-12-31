use std::collections::HashMap;

use merman::model::families::flowchart::{
    FlowEdge, FlowEdgeMarker, FlowEdgeStroke, FlowEdgeVisibility, FlowNode, FlowchartModel,
};
use serde::Deserialize;

use super::{
    Color, Command, Draft, Edge, Head, Node, Placed, Point, Rect, Stroke, TEXT, Xy, rounded, stroke,
};

const LINE_HEIGHT: f64 = TEXT * 1.5;

#[derive(Deserialize)]
pub(super) struct Layout {
    clusters: Vec<Cluster>,
    edges: Vec<LaidEdge>,
    #[serde(rename = "shapeGeometries")]
    shapes: Vec<Shape>,
}

#[derive(Deserialize)]
struct Cluster {
    #[serde(flatten)]
    around: Placed,
    title: String,
    title_label: Placed,
}

#[derive(Deserialize)]
struct LaidEdge {
    id: String,
    points: Vec<Xy>,
    label: Option<Placed>,
}

/// The shape of a node, around the middle of `allocated`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Shape {
    id: String,
    allocated: Placed,
    /// None for a shape that is only its label or its decorations, such as `text` or `brace`.
    boundary: Option<Outline>,
    label_bounds: Option<Placed>,
    #[serde(default)]
    decorations: Vec<Decoration>,
}

/// What a shape has besides its boundary, such as the inner lines of a subroutine.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Decoration {
    kind: DecorationKind,
    geometry: Option<Outline>,
    #[serde(default)]
    after_label: bool,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum DecorationKind {
    Stroke,
    Fill,
    /// A second shape, painted as the boundary is.
    Layer,
    Glyph,
}

#[derive(Deserialize)]
#[serde(tag = "shape", rename_all = "camelCase")]
enum Outline {
    Rect {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        rx: f64,
    },
    Circle {
        cx: f64,
        cy: f64,
        radius: f64,
    },
    Ellipse {
        cx: f64,
        cy: f64,
        rx: f64,
        ry: f64,
    },
    Polygon {
        points: Vec<[f64; 2]>,
    },
    Path {
        commands: Vec<PathCommand>,
    },
    Compound {
        parts: Vec<Outline>,
    },
}

#[derive(Deserialize)]
#[serde(
    tag = "command",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum PathCommand {
    Move {
        to: [f64; 2],
    },
    Line {
        to: [f64; 2],
    },
    Quad {
        control: [f64; 2],
        to: [f64; 2],
    },
    Cubic {
        control1: [f64; 2],
        control2: [f64; 2],
        to: [f64; 2],
    },
    Arc {
        rx: f64,
        ry: f64,
        large_arc: bool,
        sweep: bool,
        to: [f64; 2],
    },
    Close,
}

pub(super) fn draw(draft: &mut Draft, layout: &Layout, model: &FlowchartModel) {
    let edges: HashMap<&str, &FlowEdge> = model.edges.iter().map(|e| (e.id.as_str(), e)).collect();
    let nodes: HashMap<&str, &FlowNode> = model.nodes.iter().map(|n| (n.id.as_str(), n)).collect();

    // A subgraph holds smaller ones, which must stay in sight.
    let mut clusters: Vec<&Cluster> = layout.clusters.iter().collect();
    clusters.sort_by(|a, b| {
        (b.around.width * b.around.height).total_cmp(&(a.around.width * a.around.height))
    });
    for cluster in &clusters {
        let border = stroke(Color::Border, 1.0);
        draft.rect(
            cluster.around.around_middle(),
            4.0,
            Some(Color::MutedBackground),
            border,
        );
    }
    // Before the edges, so that no title covers an arrow.
    for cluster in &clusters {
        let title = cluster.title_label;
        draft.label(
            (title.x, title.y),
            &cluster.title,
            title.width,
            LINE_HEIGHT,
            Color::Muted,
        );
    }

    let mut labels = Vec::new();
    for laid in &layout.edges {
        let Some(edge) = edges.get(laid.id.as_str()) else {
            continue;
        };
        let mut points: Vec<Point> = laid.points.iter().map(|p| (p.x, p.y)).collect();
        // The layout leaves a loop beside its node, and an edge short of or past a slanted side.
        // Bring those ends onto the border.
        if points.len() > 1 {
            let last = points.len() - 1;
            for (id, end, next) in [(&edge.from, 0, 1), (&edge.to, last, last - 1)] {
                if let Some(shape) = layout.shapes.iter().find(|s| s.id == *id)
                    && (edge.from == edge.to
                        || matches!(shape.boundary, Some(Outline::Polygon { .. })))
                {
                    points[end] = shape.border_toward(points[next]);
                }
            }
        }
        draft.scene.edges.push(Edge {
            from: edge.from.clone(),
            to: edge.to.clone(),
            points: points.clone(),
        });
        if edge.visibility == FlowEdgeVisibility::Invisible || points.len() < 2 {
            continue;
        }
        let line = Stroke {
            color: Color::Muted,
            width: match edge.stroke_kind {
                FlowEdgeStroke::Thick => 3.5,
                _ => 1.5,
            },
            dashed: edge.stroke_kind == FlowEdgeStroke::Dotted,
        };
        draft.path(smooth(&points), None, Some(line));
        let n = points.len();
        for (marker, from, tip) in [
            (edge.start_marker, points[1], points[0]),
            (edge.end_marker, points[n - 2], points[n - 1]),
        ] {
            let head = match marker {
                FlowEdgeMarker::None => continue,
                FlowEdgeMarker::Point => Head::Point,
                FlowEdgeMarker::Circle => Head::Circle,
                FlowEdgeMarker::Cross => Head::Cross,
            };
            draft.head(head, from, tip, Color::Muted);
        }
        if let (Some(text), Some(at)) = (&edge.label, laid.label) {
            labels.push((at, text));
        }
    }

    for shape in &layout.shapes {
        let Some(node) = nodes.get(shape.id.as_str()) else {
            continue;
        };
        draft.scene.nodes.push(Node {
            id: node.id.clone(),
            bounds: shape.allocated.around_middle(),
        });
        shape.draw(draft, node, Paint::of(node, model));
    }

    // Over the nodes, as mermaid has them.
    for (at, text) in labels {
        let behind = Rect {
            x: at.x - at.width / 2.0 - 2.0,
            y: at.y - at.height / 2.0,
            width: at.width + 4.0,
            height: at.height,
        };
        draft.rect(behind, 2.0, Some(Color::Background), None);
        draft.label((at.x, at.y), text, at.width, LINE_HEIGHT, Color::Muted);
    }
}

/// The colors of one node: those of the theme, unless its classes or styles name others.
struct Paint {
    fill: Color,
    border: Color,
    ink: Color,
}

impl Paint {
    fn of(node: &FlowNode, model: &FlowchartModel) -> Self {
        let mut paint = Self {
            fill: Color::Background,
            border: Color::Primary,
            ink: Color::Foreground,
        };
        let classes = std::iter::once("default").chain(node.classes.iter().map(String::as_str));
        let styles = classes
            .filter_map(|class| model.class_defs.get(class))
            .flatten()
            .chain(&node.styles);
        for style in styles {
            let Some((name, value)) = style.split_once(':') else {
                continue;
            };
            let Some(color) = hex(value) else {
                continue;
            };
            match name.trim() {
                "fill" => paint.fill = color,
                "stroke" => paint.border = color,
                "color" => paint.ink = color,
                _ => {}
            }
        }
        paint
    }
}

/// `#rgb` or `#rrggbb`. Other ways to write a color are left to the theme.
fn hex(value: &str) -> Option<Color> {
    let digits = value.trim().strip_prefix('#')?;
    let digits: String = match digits.len() {
        3 => digits.chars().flat_map(|c| [c, c]).collect(),
        6 => digits.to_string(),
        _ => return None,
    };
    u32::from_str_radix(&digits, 16).ok().map(Color::Rgb)
}

impl Shape {
    fn draw(&self, draft: &mut Draft, node: &FlowNode, paint: Paint) {
        let middle = (self.allocated.x, self.allocated.y);
        let border = stroke(paint.border, 1.5);
        if let Some(boundary) = &self.boundary {
            boundary.draw(draft, middle, Some(paint.fill), border);
        }
        let decorate = |draft: &mut Draft, after_label: bool| {
            for decoration in &self.decorations {
                let Some(geometry) = &decoration.geometry else {
                    continue;
                };
                if decoration.after_label != after_label {
                    continue;
                }
                let (fill, stroke) = match decoration.kind {
                    DecorationKind::Stroke => (None, border),
                    DecorationKind::Fill => (Some(paint.border), None),
                    DecorationKind::Layer => (Some(paint.fill), border),
                    DecorationKind::Glyph => continue,
                };
                geometry.draw(draft, middle, fill, stroke);
            }
        };
        decorate(draft, false);
        if let Some(label) = self.label_bounds {
            let at = (
                middle.0 + label.x + label.width / 2.0,
                middle.1 + label.y + label.height / 2.0,
            );
            // A node without a label of its own shows its id.
            let text = node.label.as_deref().unwrap_or(&node.id);
            draft.label(at, text, label.width, LINE_HEIGHT, paint.ink);
        }
        decorate(draft, true);
    }

    /// The point of the border on the way from the middle of the node to `toward`.
    fn border_toward(&self, toward: Point) -> Point {
        let middle = (self.allocated.x, self.allocated.y);
        let (dx, dy) = (toward.0 - middle.0, toward.1 - middle.1);
        // How far along (dx, dy) the border is.
        let reach = match &self.boundary {
            Some(Outline::Circle { radius, .. }) => radius / dx.hypot(dy),
            Some(Outline::Ellipse { rx, ry, .. }) => 1.0 / (dx / rx).hypot(dy / ry),
            Some(Outline::Polygon { points }) => reach((dx, dy), points),
            _ => {
                let (w, h) = (self.allocated.width / 2.0, self.allocated.height / 2.0);
                reach((dx, dy), &[[-w, -h], [w, -h], [w, h], [-w, h]])
            }
        };
        if reach.is_finite() {
            (middle.0 + dx * reach, middle.1 + dy * reach)
        } else {
            toward
        }
    }
}

/// How far along a ray from the origin, in lengths of `ray`, it leaves the polygon of `corners`.
fn reach((dx, dy): Point, corners: &[[f64; 2]]) -> f64 {
    let sides = corners.iter().zip(corners.iter().cycle().skip(1));
    sides
        .filter_map(|([ax, ay], [bx, by])| {
            let (ex, ey) = (bx - ax, by - ay);
            let cross = dx * ey - dy * ex;
            let along_ray = (ax * ey - ay * ex) / cross;
            let along_side = (ax * dy - ay * dx) / cross;
            (cross != 0.0 && along_ray >= 0.0 && (-1e-9..=1.0 + 1e-9).contains(&along_side))
                .then_some(along_ray)
        })
        .fold(f64::NAN, f64::max)
}

impl Outline {
    fn draw(&self, draft: &mut Draft, middle: Point, fill: Option<Color>, stroke: Option<Stroke>) {
        let at = |x: f64, y: f64| (middle.0 + x, middle.1 + y);
        let place = |[x, y]: [f64; 2]| at(x, y);
        match self {
            Self::Rect {
                x,
                y,
                width,
                height,
                rx,
            } => {
                let (x, y) = at(*x, *y);
                let rect = Rect {
                    x,
                    y,
                    width: *width,
                    height: *height,
                };
                draft.path(rounded(rect, *rx), fill, stroke);
            }
            Self::Circle { cx, cy, radius } => draft.circle(at(*cx, *cy), *radius, fill, stroke),
            Self::Ellipse { cx, cy, rx, ry } => {
                draft.ellipse(at(*cx, *cy), (*rx, *ry), fill, stroke)
            }
            Self::Polygon { points } => {
                let points: Vec<Point> = points.iter().map(|&p| place(p)).collect();
                draft.polygon(&points, fill, stroke);
            }
            Self::Path { commands } => {
                let commands = commands
                    .iter()
                    .map(|command| match *command {
                        PathCommand::Move { to } => Command::Move(place(to)),
                        PathCommand::Line { to } => Command::Line(place(to)),
                        PathCommand::Quad { control, to } => Command::Quad {
                            control: place(control),
                            to: place(to),
                        },
                        PathCommand::Cubic {
                            control1,
                            control2,
                            to,
                        } => Command::Cubic {
                            control1: place(control1),
                            control2: place(control2),
                            to: place(to),
                        },
                        PathCommand::Arc {
                            rx,
                            ry,
                            large_arc,
                            sweep,
                            to,
                        } => Command::Arc {
                            radii: (rx, ry),
                            large: large_arc,
                            sweep,
                            to: place(to),
                        },
                        PathCommand::Close => Command::Close,
                    })
                    .collect();
                draft.path(commands, fill, stroke);
            }
            Self::Compound { parts } => {
                for part in parts {
                    part.draw(draft, middle, fill, stroke);
                }
            }
        }
    }
}

/// The layout's points are control points of mermaid's curve: smooth through their midpoints.
fn smooth(points: &[Point]) -> Vec<Command> {
    let mut commands = vec![Command::Move(points[0])];
    for pair in points[1..].windows(2) {
        let middle = ((pair[0].0 + pair[1].0) / 2.0, (pair[0].1 + pair[1].1) / 2.0);
        commands.push(Command::Quad {
            control: pair[0],
            to: middle,
        });
    }
    commands.push(Command::Line(points[points.len() - 1]));
    commands
}
