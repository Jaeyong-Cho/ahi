//! A diagram as what to paint and where.

mod er;
mod flowchart;
mod paint;
mod pie;
mod sequence;
mod state;
mod xychart;

use std::borrow::Cow;
use std::f64::consts::{FRAC_PI_2, TAU};
use std::panic::{self, AssertUnwindSafe};
use std::sync::Arc;

use merman::model::SemanticDiagramModel;
use merman::svg::SvgEnvironment;
use merman::{
    MermaidEngine, OperationControl, RenderOutput, RenderRequest, Renderer, SemanticParser,
    SourcePresentationConfig, SvgRequest,
};
use serde::Deserialize;

use crate::language::tr;

/// The width of one line of text at (size, bold), in the font that will paint it.
pub type Measure = Arc<dyn Fn(&str, f64, bool) -> f64 + Send + Sync>;

pub type Point = (f64, f64);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    fn middle(self) -> Point {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    /// How far along a ray from its middle, in lengths of `ray`, it ends.
    fn reach(self, ray: Point) -> f64 {
        let (w, h) = (self.width / 2.0, self.height / 2.0);
        reach(ray, &[[-w, -h], [w, -h], [w, h], [-w, h]])
    }
}

/// A node of a flowchart or a state diagram, a participant of a sequence diagram, or an entity of an
/// ER diagram.
#[derive(Clone, Debug)]
pub struct Node {
    pub id: String,
    pub bounds: Rect,
}

/// An edge of a flowchart, a transition of a state diagram, a message of a sequence diagram, or a
/// relationship of an ER diagram.
#[derive(Clone, Debug)]
pub struct Edge {
    pub from: String,
    pub to: String,
    pub points: Vec<Point>,
}

/// Which color of the theme, unless the diagram names its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    Background,
    Foreground,
    Muted,
    MutedBackground,
    Border,
    Primary,
    PrimaryForeground,
    Note,
    /// The faint fill of a store.
    Store,
    /// The faint fill of an external system or a user.
    Outside,
    /// The color of a series of a chart, by its position.
    Series(usize),
    Rgb(u32),
    /// The ink on a fill of this `Rgb` value, for a box that names none.
    InkOn(u32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    Move(Point),
    Line(Point),
    Quad {
        control: Point,
        to: Point,
    },
    Cubic {
        control1: Point,
        control2: Point,
        to: Point,
    },
    /// An arc of an ellipse, as in SVG.
    Arc {
        radii: Point,
        large: bool,
        sweep: bool,
        to: Point,
    },
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stroke {
    pub color: Color,
    pub width: f64,
    pub dashed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Mark {
    Path {
        commands: Vec<Command>,
        fill: Option<Color>,
        stroke: Option<Stroke>,
    },
    /// One line of text. `at` is its middle, or the middle of the end that `align` names.
    Text {
        at: Point,
        text: String,
        size: f64,
        color: Color,
        align: Align,
    },
}

#[derive(Clone, Debug, Default)]
pub struct Scene {
    pub width: f64,
    pub height: f64,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    /// Back to front.
    pub marks: Vec<Mark>,
}

/// The Scene of a mermaid flowchart, sequence diagram, state diagram, ER diagram, pie chart or XY
/// chart, or why there is none.
pub fn build(source: &str, measure: Measure) -> Result<Scene, String> {
    // The Server builds what an Agent wrote: a panic in the library must not end it.
    panic::catch_unwind(AssertUnwindSafe(|| laid_out(source, measure))).unwrap_or_else(|_| {
        Err(tr(
            "the diagram could not be laid out",
            "다이어그램을 배치할 수 없습니다",
        )
        .into())
    })
}

fn laid_out(source: &str, measure: Measure) -> Result<Scene, String> {
    // Mermaid sizes a flowchart for 14px and a sequence diagram for 16px. Both are read at 16px.
    let site = SourcePresentationConfig::from_value(serde_json::json!({
        "fontSize": TEXT,
        "themeVariables": {"fontSize": format!("{TEXT}px")},
        "flowchart": {"wrappingWidth": 200},
    }));
    let measured = measure.clone();
    let environment = SvgEnvironment::default().with_line_width_measurer(move |text, style| {
        let bold = style
            .font_weight
            .as_deref()
            .is_some_and(|w| w == "bold" || w >= "600");
        Some(measured(text, style.font_size, bold))
    });
    // The layout holds coordinates only. Labels, values and arrow styles are in the semantic
    // model.
    let parse = |source: &str| {
        SemanticParser::new()
            .parse_diagram_sync(source)
            .map(|parsed| parsed.model)
            .map_err(|error| match error {
                // A kind that ahi does not draw, so that its Agent can choose one that it does.
                merman::Error::UnsupportedDiagram { .. } | merman::Error::DetectType(_) => {
                    format!("{error}; {}", drawn())
                }
                _ => error.to_string(),
            })
    };
    let mut model = parse(source)?;
    let mut source = Cow::Borrowed(source);
    if let SemanticDiagramModel::State(_) = model {
        source = Cow::Owned(state::prepared(&source));
        model = parse(&source)?;
    }
    let empty = match &model {
        SemanticDiagramModel::Flowchart(model) => {
            model.nodes.is_empty() && model.subgraphs.is_empty()
        }
        SemanticDiagramModel::Sequence(model) => model.actor_order.is_empty(),
        SemanticDiagramModel::Er(model) => model.entities.is_empty() && model.subgraphs.is_empty(),
        SemanticDiagramModel::State(model) => model.nodes.is_empty(),
        SemanticDiagramModel::Pie(model) => model.sections.is_empty(),
        SemanticDiagramModel::XyChart(model) => model.plots.is_empty(),
        _ => false,
    };
    if empty {
        return Err(tr("there is nothing to draw", "그릴 내용이 없습니다").into());
    }
    let output = Renderer::new()
        .with_presentation_engine(MermaidEngine::new().with_site_config(site))
        .render(RenderRequest::layout_json(
            &source,
            OperationControl::new(),
            SvgRequest::default().with_environment(environment),
        ))
        .map_err(|error| error.to_string())?;
    let RenderOutput::LayoutJson(Some(output)) = output else {
        return Err("no layout".into());
    };
    let mut json = Vec::new();
    output
        .layout()
        .write_json_pretty(&mut json)
        .map_err(|error| error.to_string())?;
    let output: Output = serde_json::from_slice(&json).map_err(|error| error.to_string())?;
    let mut draft = Draft {
        scene: Scene::default(),
        measure,
    };
    match (&output.layout, &model) {
        (Layout::FlowchartV2(layout), SemanticDiagramModel::Flowchart(model)) => {
            flowchart::draw(&mut draft, layout, model)
        }
        (Layout::SequenceDiagram(layout), SemanticDiagramModel::Sequence(model)) => {
            sequence::draw(&mut draft, layout, model)
        }
        (Layout::ErDiagram(layout), SemanticDiagramModel::Er(model)) => {
            er::draw(&mut draft, layout, model)
        }
        (Layout::StateDiagramV2(layout), SemanticDiagramModel::State(model)) => {
            state::draw(&mut draft, layout, model)
        }
        (Layout::PieDiagram(layout), SemanticDiagramModel::Pie(model)) => {
            pie::draw(&mut draft, layout, model)
        }
        (Layout::XyChartDiagram(layout), SemanticDiagramModel::XyChart(model)) => {
            xychart::draw(&mut draft, layout, model)
        }
        _ => return Err(drawn().into()),
    }
    Ok(draft.finish())
}

const TEXT: f64 = 16.0;
const LINE_HEIGHT: f64 = TEXT * 1.5;

/// The kinds that ahi draws, for who wrote another one.
fn drawn() -> &'static str {
    tr(
        "only flowcharts, sequence diagrams, state diagrams, ER diagrams, pie charts and XY charts \
         are drawn",
        "flowchart, sequence diagram, state diagram, ER diagram, pie chart, XY chart만 그립니다",
    )
}

#[derive(Deserialize)]
struct Output {
    layout: Layout,
}

#[derive(Deserialize)]
enum Layout {
    FlowchartV2(flowchart::Layout),
    SequenceDiagram(sequence::Layout),
    ErDiagram(er::Layout),
    StateDiagramV2(state::Layout),
    PieDiagram(pie::Layout),
    XyChartDiagram(xychart::Layout),
}

/// A point as the layout writes it.
#[derive(Clone, Copy, Deserialize)]
struct Xy {
    x: f64,
    y: f64,
}

/// A box as the layout writes it: around its middle for a node, from its corner for the rest.
#[derive(Clone, Copy, Deserialize)]
struct Placed {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl Placed {
    fn around_middle(self) -> Rect {
        Rect {
            x: self.x - self.width / 2.0,
            y: self.y - self.height / 2.0,
            width: self.width,
            height: self.height,
        }
    }

    fn at_corner(self) -> Rect {
        Rect {
            x: self.x,
            y: self.y,
            width: self.width,
            height: self.height,
        }
    }
}

/// The box of a subgraph, and its title.
#[derive(Deserialize)]
struct Cluster {
    #[serde(flatten)]
    around: Placed,
    title: String,
    title_label: Placed,
}

fn stroke(color: Color, width: f64) -> Option<Stroke> {
    Some(Stroke {
        color,
        width,
        dashed: false,
    })
}

enum Head {
    Point,
    Open,
    Circle,
    Cross,
}

/// A Scene being drawn, back to front.
struct Draft {
    scene: Scene,
    measure: Measure,
}

impl Draft {
    fn path(&mut self, commands: Vec<Command>, fill: Option<Color>, stroke: Option<Stroke>) {
        if !commands.is_empty() {
            self.scene.marks.push(Mark::Path {
                commands,
                fill,
                stroke,
            });
        }
    }

    fn polyline(&mut self, points: &[Point], stroke: Option<Stroke>) {
        self.path(through(points), None, stroke);
    }

    fn polygon(&mut self, points: &[Point], fill: Option<Color>, stroke: Option<Stroke>) {
        let mut commands = through(points);
        commands.push(Command::Close);
        self.path(commands, fill, stroke);
    }

    fn rect(&mut self, rect: Rect, radius: f64, fill: Option<Color>, stroke: Option<Stroke>) {
        self.path(rounded(rect, radius), fill, stroke);
    }

    fn circle(&mut self, middle: Point, radius: f64, fill: Option<Color>, stroke: Option<Stroke>) {
        self.ellipse(middle, (radius, radius), fill, stroke);
    }

    fn ellipse(
        &mut self,
        (x, y): Point,
        (rx, ry): Point,
        fill: Option<Color>,
        stroke: Option<Stroke>,
    ) {
        let half = |to| Command::Arc {
            radii: (rx, ry),
            large: false,
            sweep: true,
            to,
        };
        let commands = vec![
            Command::Move((x - rx, y)),
            half((x + rx, y)),
            half((x - rx, y)),
            Command::Close,
        ];
        self.path(commands, fill, stroke);
    }

    /// The head of an arrow that reaches `tip` from the direction of `from`.
    fn head(&mut self, head: Head, from: Point, tip: Point, color: Color) {
        let (dx, dy) = (tip.0 - from.0, tip.1 - from.1);
        let length = dx.hypot(dy).max(0.001);
        let (x, y) = (dx / length, dy / length);
        let at = |back: f64, side: f64| (tip.0 - x * back - y * side, tip.1 - y * back + x * side);
        match head {
            Head::Point => self.polygon(&[tip, at(9.0, 5.0), at(9.0, -5.0)], Some(color), None),
            Head::Open => self.polyline(&[at(9.0, 5.0), tip, at(9.0, -5.0)], stroke(color, 1.5)),
            Head::Circle => self.circle(at(4.0, 0.0), 4.0, Some(color), None),
            Head::Cross => {
                self.polyline(&[at(10.0, 5.0), at(0.0, -5.0)], stroke(color, 1.5));
                self.polyline(&[at(10.0, -5.0), at(0.0, 5.0)], stroke(color, 1.5));
            }
        }
    }

    fn line_of_text(&mut self, at: Point, text: &str, size: f64, color: Color, align: Align) {
        self.scene.marks.push(Mark::Text {
            at,
            text: text.to_string(),
            size,
            color,
            align,
        });
    }

    /// `lines`, `line_height` apart, the middle of the first one at `first`.
    fn paragraph(&mut self, lines: &[String], first: Point, line_height: f64, color: Color) {
        for (index, line) in lines.iter().enumerate() {
            let at = (first.0, first.1 + index as f64 * line_height);
            self.line_of_text(at, line, TEXT, color, Align::Center);
        }
    }

    /// `text` in lines no wider than `width`, centred on `middle`.
    fn label(&mut self, middle: Point, text: &str, width: f64, line_height: f64, color: Color) {
        let lines = self.wrap(text, width);
        let above = (lines.len() as f64 - 1.0) / 2.0 * line_height;
        self.paragraph(&lines, (middle.0, middle.1 - above), line_height, color);
    }

    fn clusters(&mut self, clusters: &[Cluster]) {
        // A subgraph holds smaller ones, which must stay in sight.
        let mut clusters: Vec<&Cluster> = clusters.iter().collect();
        clusters.sort_by(|a, b| {
            (b.around.width * b.around.height).total_cmp(&(a.around.width * a.around.height))
        });
        for cluster in &clusters {
            let border = stroke(Color::Border, 1.0);
            self.rect(
                cluster.around.around_middle(),
                4.0,
                Some(Color::MutedBackground),
                border,
            );
        }
        // Before the edges, so that no title covers an arrow.
        for cluster in &clusters {
            let title = cluster.title_label;
            self.label(
                (title.x, title.y),
                &cluster.title,
                title.width,
                LINE_HEIGHT,
                Color::Muted,
            );
        }
    }

    /// The label of an edge, over what it crosses, in letters of `size`.
    fn edge_label(&mut self, at: Placed, text: &str, size: f64) {
        let behind = Rect {
            x: at.x - at.width / 2.0 - 2.0,
            y: at.y - at.height / 2.0,
            width: at.width + 4.0,
            height: at.height,
        };
        self.rect(behind, 2.0, Some(Color::Background), None);
        // `wrap` measures at the size of the other text.
        let lines = self.wrap(text, at.width * TEXT / size);
        let above = (lines.len() as f64 - 1.0) / 2.0 * size * 1.5;
        for (index, line) in lines.iter().enumerate() {
            let middle = (at.x, at.y - above + index as f64 * size * 1.5);
            self.line_of_text(middle, line, size, Color::Muted, Align::Center);
        }
    }

    /// The lines of `text`, broken where it says to and between words where it is wider than
    /// `width`. A word that is too wide on its own is broken between characters.
    fn wrap(&self, text: &str, width: f64) -> Vec<String> {
        // The layout measured the same text to get `width`, so allow for rounding.
        let fits = |line: &str| (self.measure)(line, TEXT, false) <= width + 2.0;
        let text = text
            .replace("<br />", "\n")
            .replace("<br/>", "\n")
            .replace("<br>", "\n");
        let mut lines = Vec::new();
        for paragraph in text.split('\n') {
            let mut line = String::new();
            for word in paragraph.split_whitespace() {
                let longer = if line.is_empty() {
                    word.to_string()
                } else {
                    format!("{line} {word}")
                };
                if fits(&longer) {
                    line = longer;
                    continue;
                }
                if !line.is_empty() {
                    lines.push(std::mem::take(&mut line));
                }
                for character in word.chars() {
                    line.push(character);
                    if !fits(&line) && line.chars().count() > 1 {
                        line.pop();
                        lines.push(std::mem::replace(&mut line, character.to_string()));
                    }
                }
            }
            lines.push(line);
        }
        lines
    }

    /// Moves everything so that the Scene starts at its origin, with a margin around it.
    fn finish(self) -> Scene {
        const MARGIN: f64 = 8.0;
        let Draft { mut scene, measure } = self;
        let mut extent: Vec<Point> = Vec::new();
        for Node { bounds: b, .. } in &scene.nodes {
            extent.extend([(b.x, b.y), (b.x + b.width, b.y + b.height)]);
        }
        for mark in &mut scene.marks {
            match mark {
                Mark::Path { commands, .. } => {
                    let mut from = (0.0, 0.0);
                    for command in commands {
                        if let Command::Arc {
                            radii,
                            large,
                            sweep,
                            to,
                        } = *command
                        {
                            extent.extend(arc_extremes(from, radii, large, sweep, to));
                        }
                        for &mut point in command.points() {
                            extent.push(point);
                            from = point;
                        }
                    }
                }
                Mark::Text {
                    at,
                    text,
                    size,
                    align,
                    ..
                } => {
                    let width = measure(text, *size, false);
                    let left = match align {
                        Align::Left => at.0,
                        Align::Center => at.0 - width / 2.0,
                        Align::Right => at.0 - width,
                    };
                    extent.extend([(left, at.1 - *size), (left + width, at.1 + *size)]);
                }
            }
        }
        let Some(&first) = extent.first() else {
            return scene;
        };
        let (min, max) = extent.iter().fold((first, first), |(min, max), p| {
            (
                (min.0.min(p.0), min.1.min(p.1)),
                (max.0.max(p.0), max.1.max(p.1)),
            )
        });
        let shift = |point: &mut Point| {
            point.0 += MARGIN - min.0;
            point.1 += MARGIN - min.1;
        };
        for node in &mut scene.nodes {
            node.bounds.x += MARGIN - min.0;
            node.bounds.y += MARGIN - min.1;
        }
        scene
            .edges
            .iter_mut()
            .flat_map(|e| &mut e.points)
            .for_each(shift);
        for mark in &mut scene.marks {
            match mark {
                Mark::Path { commands, .. } => commands
                    .iter_mut()
                    .flat_map(Command::points)
                    .for_each(shift),
                Mark::Text { at, .. } => shift(at),
            }
        }
        scene.width = max.0 - min.0 + 2.0 * MARGIN;
        scene.height = max.1 - min.1 + 2.0 * MARGIN;
        scene
    }
}

impl Command {
    fn points(&mut self) -> impl Iterator<Item = &mut Point> {
        let points = match self {
            Self::Move(to) | Self::Line(to) | Self::Arc { to, .. } => [Some(to), None, None],
            Self::Quad { control, to } => [Some(control), Some(to), None],
            Self::Cubic {
                control1,
                control2,
                to,
            } => [Some(control1), Some(control2), Some(to)],
            Self::Close => [None, None, None],
        };
        points.into_iter().flatten()
    }
}

/// The leftmost, rightmost, highest and lowest points of an arc's ellipse that the arc passes
/// through. An arc can reach further than its two ends.
fn arc_extremes(
    from: Point,
    (rx, ry): Point,
    large: bool,
    sweep: bool,
    to: Point,
) -> impl Iterator<Item = Point> {
    // The middle of the ellipse, as SVG finds it from the ends of an arc.
    let (hx, hy) = ((from.0 - to.0) / 2.0, (from.1 - to.1) / 2.0);
    let stretch = (hx / rx).hypot(hy / ry);
    // Radii too small to join the ends are scaled up until they do.
    let (rx, ry) = (rx * stretch.max(1.0), ry * stretch.max(1.0));
    let side = if large == sweep { -1.0 } else { 1.0 };
    let across = side * (1.0 / (stretch * stretch) - 1.0).max(0.0).sqrt();
    let (ox, oy) = (across * rx * hy / ry, -across * ry * hx / rx);
    let (x, y) = (ox + (from.0 + to.0) / 2.0, oy + (from.1 + to.1) / 2.0);
    let start = ((hy - oy) / ry).atan2((hx - ox) / rx);
    let end = ((-hy - oy) / ry).atan2((-hx - ox) / rx);
    let (first, last) = if sweep { (start, end) } else { (end, start) };
    let span = (last - first).rem_euclid(TAU);
    [(rx, 0.0), (0.0, ry), (-rx, 0.0), (0.0, -ry)]
        .into_iter()
        .enumerate()
        .filter(move |&(quarter, _)| (quarter as f64 * FRAC_PI_2 - first).rem_euclid(TAU) <= span)
        .map(move |(_, (dx, dy))| (x + dx, y + dy))
}

/// Straight lines from each point to the next.
fn through(points: &[Point]) -> Vec<Command> {
    points
        .iter()
        .enumerate()
        .map(|(index, &point)| match index {
            0 => Command::Move(point),
            _ => Command::Line(point),
        })
        .collect()
}

/// The point of a node's border on the way from its `middle` to `toward`. `reach` says how far
/// along that way the border is.
fn border_toward(middle: Point, toward: Point, reach: impl FnOnce(Point) -> f64) -> Point {
    let (dx, dy) = (toward.0 - middle.0, toward.1 - middle.1);
    let reach = reach((dx, dy));
    if reach.is_finite() {
        (middle.0 + dx * reach, middle.1 + dy * reach)
    } else {
        toward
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

fn rounded(rect: Rect, radius: f64) -> Vec<Command> {
    let Rect {
        x,
        y,
        width,
        height,
    } = rect;
    let (right, bottom) = (x + width, y + height);
    let r = radius.min(width / 2.0).min(height / 2.0);
    if r <= 0.0 {
        let mut commands = through(&[(x, y), (right, y), (right, bottom), (x, bottom)]);
        commands.push(Command::Close);
        return commands;
    }
    let corner = |to| Command::Arc {
        radii: (r, r),
        large: false,
        sweep: true,
        to,
    };
    vec![
        Command::Move((x + r, y)),
        Command::Line((right - r, y)),
        corner((right, y + r)),
        Command::Line((right, bottom - r)),
        corner((right - r, bottom)),
        Command::Line((x + r, bottom)),
        corner((x, bottom - r)),
        Command::Line((x, y + r)),
        corner((x + r, y)),
        Command::Close,
    ]
}
