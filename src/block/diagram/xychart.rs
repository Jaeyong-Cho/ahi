use merman::model::families::xy_chart::{XyChartDiagramModel, XyChartPlotType};
use serde::Deserialize;

use super::{Align, Color, Command, Draft, Mark, Point, Rect, TEXT, stroke};

#[derive(Deserialize)]
pub(super) struct Layout {
    drawables: Vec<Drawable>,
}

/// Elements of one kind. `groupTexts` says what part of the chart they are.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Drawable {
    Rect {
        #[serde(rename = "groupTexts")]
        group: Vec<String>,
        data: Vec<Bar>,
    },
    Path {
        #[serde(rename = "groupTexts")]
        group: Vec<String>,
        data: Vec<Stroked>,
    },
    Text {
        #[serde(rename = "groupTexts")]
        group: Vec<String>,
        data: Vec<Words>,
    },
}

#[derive(Deserialize)]
struct Bar {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[derive(Deserialize)]
struct Stroked {
    path: String,
    #[serde(rename = "strokeWidth")]
    width: f64,
}

#[derive(Deserialize)]
struct Words {
    text: String,
    x: f64,
    y: f64,
    #[serde(rename = "fontSize")]
    size: f64,
    #[serde(rename = "verticalPos")]
    vertical: String,
    #[serde(rename = "horizontalPos")]
    horizontal: String,
}

pub(super) fn draw(draft: &mut Draft, layout: &Layout, model: &XyChartDiagramModel) {
    // The legend lists the named plots in their order, the markers of bars apart from those of
    // lines.
    let named = |kind: XyChartPlotType| {
        model
            .plots
            .iter()
            .enumerate()
            .filter_map(move |(index, p)| {
                let named = p.title.as_ref().is_some_and(|title| !title.is_empty());
                (named && p.plot_type == kind).then_some(index)
            })
    };
    // The titles go last, over what the rest turns out to cover.
    let (mut title, mut side_title) = (None, None);
    for drawable in &layout.drawables {
        match drawable {
            Drawable::Rect { group, data } => {
                // The bars of one plot, or else the markers of the legend.
                let plots = match series(group) {
                    Some(index) => vec![index; data.len()],
                    None => named(XyChartPlotType::Bar).collect(),
                };
                for (bar, index) in data.iter().zip(plots) {
                    let rect = Rect {
                        x: bar.x,
                        y: bar.y,
                        width: bar.width,
                        height: bar.height,
                    };
                    draft.rect(rect, 0.0, Some(Color::Series(index)), None);
                }
            }
            Drawable::Path { group, data } => {
                let mut legend = named(XyChartPlotType::Line);
                for stroked in data {
                    let index = series(group).or_else(|| {
                        group
                            .iter()
                            .any(|g| g == "legend")
                            .then(|| legend.next())
                            .flatten()
                    });
                    let color = index.map_or(Color::Muted, Color::Series);
                    let commands = commands(&stroked.path);
                    // A line of one value has no length.
                    match commands[..] {
                        [Command::Move(at), Command::Close] => {
                            draft.circle(at, 3.0, Some(color), None)
                        }
                        _ => draft.path(commands, None, stroke(color, stroked.width)),
                    }
                }
            }
            Drawable::Text { group, data } => {
                let is = |part: &str| group.iter().any(|g| g == part);
                for words in data {
                    if is("chart-title") {
                        title = Some(words);
                    } else if is("left-axis") && is("title") {
                        side_title = Some(words);
                    } else {
                        let color = if is("label") && !is("legend") {
                            Color::Muted
                        } else {
                            Color::Foreground
                        };
                        text(draft, words, color);
                    }
                }
            }
        }
    }
    // GPUI has no rotated text. The title of the left axis is a line of its own above the chart,
    // and that of the chart moves up to make room.
    let mut above = None;
    if let Some(words) = side_title {
        let (left, top) = corner(&draft.scene.marks);
        let y = top - TEXT;
        draft.line_of_text(
            (left, y),
            &words.text,
            words.size,
            Color::Foreground,
            Align::Left,
        );
        above = Some(y - TEXT * 1.5);
    }
    if let Some(words) = title {
        let at = (words.x, above.unwrap_or(words.y));
        draft.line_of_text(
            at,
            &words.text,
            words.size,
            Color::Foreground,
            Align::Center,
        );
    }
}

/// The plot that a group such as `bar-plot-1` belongs to.
fn series(group: &[String]) -> Option<usize> {
    group
        .iter()
        .find_map(|g| g.rsplit_once("-plot-")?.1.parse().ok())
}

fn text(draft: &mut Draft, words: &Words, color: Color) {
    let y = match words.vertical.as_str() {
        "top" => words.y + words.size / 2.0,
        _ => words.y,
    };
    let align = match words.horizontal.as_str() {
        "left" => Align::Left,
        "right" => Align::Right,
        _ => Align::Center,
    };
    draft.line_of_text((words.x, y), &words.text, words.size, color, align);
}

/// The leftmost and topmost that `marks` reach, near enough for text.
fn corner(marks: &[Mark]) -> Point {
    let mut corner = (f64::MAX, f64::MAX);
    let mut reach = |x: f64, y: f64| corner = (f64::min(corner.0, x), f64::min(corner.1, y));
    for mark in marks {
        match mark {
            Mark::Path { commands, .. } => {
                for command in commands {
                    if let Command::Move((x, y)) | Command::Line((x, y)) = *command {
                        reach(x, y);
                    }
                }
            }
            Mark::Text { at, size, .. } => reach(at.0, at.1 - size / 2.0),
        }
    }
    corner
}

/// The `M`, `L` and `Z` of an SVG path, which is all that the layout writes.
fn commands(path: &str) -> Vec<Command> {
    let spaced = path
        .replace('M', " M ")
        .replace('L', " L ")
        .replace('Z', " Z ")
        .replace(',', " ");
    let mut words = spaced.split_whitespace();
    let mut commands = Vec::new();
    let mut moving = true;
    while let Some(word) = words.next() {
        match word {
            "M" => moving = true,
            "L" => moving = false,
            "Z" => commands.push(Command::Close),
            x => {
                let (Ok(x), Some(Ok(y))) = (x.parse(), words.next().map(str::parse)) else {
                    break;
                };
                commands.push(if moving {
                    Command::Move((x, y))
                } else {
                    Command::Line((x, y))
                });
            }
        }
    }
    commands
}
