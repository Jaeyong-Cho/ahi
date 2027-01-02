//! Markdown in, Blocks out, and for a diagram its nodes, edges and coordinates, or an error.

use std::sync::Arc;

use ahi::block::diagram::{self, Color, Command, Edge, Mark, Measure, Node, Point, Scene};
use ahi::block::layers::{self, Item as Chip, Layer, Layers};
use ahi::block::mockup::{self, Button, Item, Mockup, Node as Part, Tab, Tone};
use ahi::block::{Block, blocks, unreadable_blocks};

/// Every character is a fixed share of the size wide, Hangul twice that of the rest.
fn measure() -> Measure {
    Arc::new(|text, size, _| {
        text.chars()
            .map(|c| if c.is_ascii() { 0.55 } else { 1.0 })
            .sum::<f64>()
            * size
    })
}

fn scene(source: &str) -> Scene {
    diagram::build(source, measure()).unwrap()
}

fn diagram_block(source: &str, closed: bool) -> Block {
    Block::Diagram {
        source: source.into(),
        closed,
    }
}

fn node<'a>(scene: &'a Scene, id: &str) -> &'a Node {
    scene.nodes.iter().find(|n| n.id == id).unwrap()
}

fn edge<'a>(scene: &'a Scene, from: &str, to: &str) -> &'a Edge {
    scene
        .edges
        .iter()
        .find(|e| e.from == from && e.to == to)
        .unwrap()
}

/// Whether `point` is on the border of the rectangle of `node`.
fn on_border(node: &Node, (x, y): Point) -> bool {
    let b = node.bounds;
    let (dx, dy) = (
        (x - (b.x + b.width / 2.0)).abs() - b.width / 2.0,
        (y - (b.y + b.height / 2.0)).abs() - b.height / 2.0,
    );
    dx.max(dy).abs() < 0.5
}

fn texts(scene: &Scene) -> Vec<&str> {
    scene
        .marks
        .iter()
        .filter_map(|mark| match mark {
            Mark::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// The paths that start inside `node`.
fn paths_in<'a>(scene: &'a Scene, node: &Node) -> Vec<&'a [Command]> {
    let b = node.bounds;
    scene
        .marks
        .iter()
        .filter_map(|mark| match mark {
            Mark::Path { commands, .. } => Some(commands.as_slice()),
            _ => None,
        })
        .filter(|commands| {
            matches!(commands[0], Command::Move((x, y))
                if x >= b.x - 0.5 && x <= b.x + b.width + 0.5
                    && y >= b.y - 0.5 && y <= b.y + b.height + 0.5)
        })
        .collect()
}

#[test]
fn a_reply_has_a_block_for_each_mermaid_fence() {
    let reply = "Look:\n\n```mermaid\nflowchart TD\n  A-->B\n```\n\n```rust\nfn a() {}\n```\n\n\
                 - in a list\n\n  ```mermaid\n  sequenceDiagram\n  ```\n";
    assert_eq!(
        blocks(reply),
        [
            diagram_block("flowchart TD\n  A-->B", true),
            diagram_block("sequenceDiagram", true),
        ]
    );
}

#[test]
fn a_fence_the_agent_is_still_writing_is_not_closed() {
    for (reply, source) in [
        ("```mermaid", ""),
        ("```mermaid\n", ""),
        ("```mermaid\nflowchart TD\n  A-->", "flowchart TD\n  A-->"),
        ("```mermaid\nflowchart TD\n``", "flowchart TD\n``"),
        ("````mermaid\nflowchart TD\n```", "flowchart TD\n```"),
    ] {
        assert_eq!(blocks(reply), [diagram_block(source, false)], "{reply:?}");
    }
    assert_eq!(
        blocks("> ~~~mermaid\n> pie\n> ~~~"),
        [diagram_block("pie", true)]
    );
}

#[test]
fn a_flowchart_has_its_nodes_and_edges_in_place() {
    let scene = scene("flowchart TD\n  A[Start] -->|go| B{Choose}\n  B --> C[(Store)]");
    let ids: Vec<_> = scene.nodes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(ids.len(), 3, "{ids:?}");
    let (a, b, c) = (node(&scene, "A"), node(&scene, "B"), node(&scene, "C"));
    assert!(a.bounds.y + a.bounds.height < b.bounds.y);
    assert!(b.bounds.y + b.bounds.height < c.bounds.y);
    let points = &edge(&scene, "A", "B").points;
    assert!(on_border(a, points[0]), "{points:?}");
    assert_eq!(texts(&scene), ["Start", "Choose", "Store", "go"]);
    for n in &scene.nodes {
        let b = n.bounds;
        assert!(b.x >= 0.0 && b.y >= 0.0, "{n:?}");
        assert!(b.x + b.width <= scene.width && b.y + b.height <= scene.height);
    }
}

#[test]
fn a_long_label_is_wrapped_between_words() {
    let scene = scene(
        "flowchart TD\n  A[다이어그램으로 바꿔서 사용자에게 보여주는 긴 라벨]\n  B[one<br/>two]",
    );
    let lines = texts(&scene);
    assert!(lines.len() > 3, "{lines:?}");
    assert_eq!(
        lines[..lines.len() - 2].join(" "),
        "다이어그램으로 바꿔서 사용자에게 보여주는 긴 라벨"
    );
    assert_eq!(lines[lines.len() - 2..], ["one", "two"]);
}

#[test]
fn a_node_takes_the_colors_of_its_class() {
    let scene =
        scene("flowchart TD\n  A[a]\n  classDef hot fill:#fde8d8,color:#863716\n  class A hot");
    assert!(scene.marks.iter().any(|mark| matches!(
        mark,
        Mark::Path {
            fill: Some(Color::Rgb(0xfde8d8)),
            ..
        }
    )));
    assert!(scene.marks.iter().any(|mark| matches!(
        mark,
        Mark::Text {
            color: Color::Rgb(0x863716),
            ..
        }
    )));
}

/// The fill of the shape of the node `id`, and the color of its label `text`.
fn colors(scene: &Scene, id: &str, text: &str) -> (Color, Color) {
    let b = node(scene, id).bounds;
    let fill = scene.marks.iter().find_map(|mark| match mark {
        Mark::Path {
            commands,
            fill: Some(fill),
            // Not the head of an arrow, which has no outline.
            stroke: Some(_),
        } if matches!(commands[0], Command::Move((x, y))
            if x >= b.x - 0.5 && x <= b.x + b.width + 0.5
                && y >= b.y - 0.5 && y <= b.y + b.height + 0.5) =>
        {
            Some(*fill)
        }
        _ => None,
    });
    let ink = scene.marks.iter().find_map(|mark| match mark {
        Mark::Text { text: t, color, .. } if t == text => Some(*color),
        _ => None,
    });
    (fill.unwrap(), ink.unwrap())
}

#[test]
fn the_focus_of_a_flowchart_stands_out_without_a_class_of_its_own() {
    let scene = scene("flowchart TD\n  A[a]:::focus --> B[b]\n  C[(c)]:::focus --> D[(d)]");
    let focus = (Color::Primary, Color::PrimaryForeground);
    assert_eq!(colors(&scene, "A", "a"), focus);
    assert_eq!(
        colors(&scene, "B", "b"),
        (Color::Background, Color::Foreground)
    );
    assert_eq!(colors(&scene, "C", "c"), focus);
    // A focused store stays a cylinder.
    assert!(paths_in(&scene, node(&scene, "C")).iter().any(|path| {
        path.iter()
            .any(|c| matches!(c, Command::Arc { .. } | Command::Cubic { .. }))
    }));
    // Its rim shows on the fill.
    assert!(!scene.marks.iter().any(|mark| matches!(
        mark,
        Mark::Path {
            fill: Some(Color::Primary),
            stroke: Some(stroke),
            ..
        } if stroke.color == Color::Primary
    )));
}

#[test]
fn the_focus_of_a_shape_without_an_outline_can_be_read() {
    for shape in [
        "shape: text",
        "shape: brace",
        "shape: brace-r",
        "shape: braces",
        "icon: \"fa:user\"",
        "img: \"https://x/y.png\"",
        "shape: sm-circ",
        "shape: fork",
    ] {
        let scene = scene(&format!(
            "flowchart TD\n  A@{{ {shape}, label: \"why\" }}\n  class A focus"
        ));
        for mark in &scene.marks {
            match mark {
                // On no fill of the focus, so not in the ink that only it can carry.
                Mark::Text { at, color, .. } => {
                    let on_fill = scene.marks.iter().any(|under| {
                        matches!(under, Mark::Path { commands, fill: Some(Color::Primary), .. }
                            if around(commands, *at))
                    });
                    assert!(
                        on_fill || *color != Color::PrimaryForeground,
                        "{shape}: {:?}",
                        scene.marks
                    );
                }
                Mark::Path {
                    fill: None,
                    stroke: Some(stroke),
                    commands,
                } => {
                    let on_fill = scene.marks.iter().any(|under| {
                        matches!(under, Mark::Path { commands: area, fill: Some(Color::Primary), .. }
                            if commands.first().and_then(end).is_some_and(|p| around(area, p)))
                    });
                    assert!(
                        on_fill || stroke.color != Color::PrimaryForeground,
                        "{shape}: {:?}",
                        scene.marks
                    );
                }
                _ => {}
            }
        }
    }
}

/// Where `command` ends.
fn end(command: &Command) -> Option<Point> {
    match *command {
        Command::Move(to) | Command::Line(to) => Some(to),
        Command::Quad { to, .. } | Command::Cubic { to, .. } | Command::Arc { to, .. } => Some(to),
        Command::Close => None,
    }
}

/// Whether the box around the ends of `path` holds `point`.
fn around(path: &[Command], (x, y): Point) -> bool {
    let ends: Vec<Point> = path.iter().filter_map(end).collect();
    ends.iter().any(|p| p.0 <= x + 0.5)
        && ends.iter().any(|p| p.0 >= x - 0.5)
        && ends.iter().any(|p| p.1 <= y + 0.5)
        && ends.iter().any(|p| p.1 >= y - 0.5)
}

#[test]
fn a_store_and_an_outside_system_are_told_apart_by_their_fill() {
    let scene = scene(
        "flowchart TD\n  A[(a)] --> B([b]) --> C(c) --> D[d]\n  \
         E@{ shape: db, label: e } --> F@{ shape: pill, label: f } --> G@{ shape: event, label: g }",
    );
    let fill = |id: &str| colors(&scene, id, &id.to_lowercase()).0;
    assert_eq!(fill("A"), Color::Store);
    assert_eq!(fill("E"), Color::Store);
    for id in ["B", "C", "F", "G"] {
        assert_eq!(fill(id), Color::Outside, "{id}");
    }
    assert_eq!(fill("D"), Color::Background);
}

#[test]
fn the_colors_an_agent_names_win_over_focus_and_shape() {
    let scene = scene(
        "flowchart TD\n  A[(a)]:::focus --> B([b])\n  C[c]:::focus\n  \
         classDef focus fill:#fde8d8\n  style B fill:#010203,color:#040506\n  \
         style C color:#070809",
    );
    // With a fill and no color, the ink is one that can be read on that fill.
    assert_eq!(
        colors(&scene, "A", "a"),
        (Color::Rgb(0xfde8d8), Color::InkOn(0xfde8d8))
    );
    assert_eq!(
        colors(&scene, "B", "b"),
        (Color::Rgb(0x010203), Color::Rgb(0x040506))
    );
}

#[test]
fn a_subgraph_title_is_under_the_edges_that_cross_it() {
    let scene = scene("flowchart TD\n  U --> A\n  subgraph core [Core]\n    A\n  end");
    let start = edge(&scene, "U", "A").points[0];
    let title = scene
        .marks
        .iter()
        .position(|mark| matches!(mark, Mark::Text { text, .. } if text == "Core"))
        .unwrap();
    let line = scene
        .marks
        .iter()
        .position(|mark| matches!(mark, Mark::Path { commands, .. } if commands[0] == Command::Move(start)))
        .unwrap();
    assert!(title < line);
}

#[test]
fn shapes_have_their_inner_lines() {
    let scene = scene("flowchart LR\n  S[[sub]] --- D(((dbl))) --- C[(db)]");
    for (id, at_least) in [("S", 3), ("D", 2), ("C", 2)] {
        let paths = paths_in(&scene, node(&scene, id));
        // The edge that leaves a node also starts on it.
        assert!(paths.len() >= at_least, "{id}: {paths:?}");
    }
}

#[test]
fn a_self_loop_starts_and_ends_on_its_node() {
    for source in [
        "flowchart TD\n  S --> E --> T\n  E -->|again| E",
        "flowchart LR\n  subgraph g [Title]\n    A-->B\n  end\n  E --> E",
    ] {
        let scene = scene(source);
        let points = &edge(&scene, "E", "E").points;
        let e = node(&scene, "E");
        assert!(on_border(e, points[0]), "{points:?} {:?}", e.bounds);
        assert!(
            on_border(e, points[points.len() - 1]),
            "{points:?} {:?}",
            e.bounds
        );
    }
}

#[test]
fn an_edge_reaches_the_slanted_side_of_its_node() {
    let scene = scene("flowchart LR\n  F[/lean/] --- E[end]");
    let (x, y) = edge(&scene, "F", "E").points[0];
    let f = node(&scene, "F").bounds;
    // The right side of the parallelogram, halfway up, is inside its bounds.
    assert!((y - (f.y + f.height / 2.0)).abs() < 1.0);
    assert!(x < f.x + f.width - 1.0, "{x} {f:?}");
}

#[test]
fn an_invisible_edge_is_not_drawn() {
    let shown = scene("flowchart TD\n  A --- B").marks.len();
    let hidden = scene("flowchart TD\n  A ~~~ B").marks.len();
    assert!(hidden < shown);
}

#[test]
fn a_sequence_diagram_has_its_participants_and_messages_in_place() {
    let scene = scene(
        "sequenceDiagram\n  autonumber\n  actor U as User\n  participant H as ahi\n  \
         U->>H: hello\n  Note over U,H: a note\n  loop again\n    H-->>U: chunk\n  end\n  \
         H->>H: think",
    );
    let (u, h) = (node(&scene, "U"), node(&scene, "H"));
    assert!(u.bounds.x + u.bounds.width < h.bounds.x);
    let hello = &scene.edges[0];
    assert_eq!((hello.from.as_str(), hello.to.as_str()), ("U", "H"));
    assert!(hello.points[0].0 < hello.points[1].0);
    assert!(scene.edges[1].points[0].1 > hello.points[0].1);
    assert_eq!(scene.edges.len(), 3);
    let texts = texts(&scene);
    for text in [
        "User", "ahi", "hello", "a note", "loop", "[again]", "chunk", "think", "1", "3",
    ] {
        assert!(texts.contains(&text), "{text}: {texts:?}");
    }
}

#[test]
fn the_lines_of_a_message_stay_above_its_arrow() {
    for message in ["A->>B", "A->>A"] {
        let scene = scene(&format!(
            "sequenceDiagram\n  participant B\n  {message}: one<br/>two<br/>three"
        ));
        let arrow = scene.edges[0].points[0].1;
        let last = scene
            .marks
            .iter()
            .find_map(|mark| match mark {
                Mark::Text { text, at, .. } if text == "three" => Some(at.1),
                _ => None,
            })
            .unwrap();
        // Half a line of text, and the circle of a number.
        assert!(last + 8.0 + 9.0 < arrow, "{message}: {last} {arrow}");
    }
}

/// The outline of each path filled with the color of the series `index`.
fn filled(scene: &Scene, index: usize) -> Vec<&[Command]> {
    scene
        .marks
        .iter()
        .filter_map(|mark| match mark {
            Mark::Path {
                commands,
                fill: Some(Color::Series(i)),
                ..
            } if *i == index => Some(commands.as_slice()),
            _ => None,
        })
        .collect()
}

/// The bars of a series of an XY chart as (left, top, right, bottom), without the marker of the
/// legend.
fn bars(scene: &Scene, index: usize) -> Vec<(f64, f64, f64, f64)> {
    filled(scene, index)
        .into_iter()
        .filter_map(|commands| {
            let [
                Command::Move(a),
                Command::Line(_),
                Command::Line(c),
                Command::Line(_),
                Command::Close,
            ] = commands
            else {
                return None;
            };
            (c.0 - a.0 > 20.0).then_some((a.0, a.1, c.0, c.1))
        })
        .collect()
}

/// The line through the points of a series of an XY chart.
fn line(scene: &Scene, index: usize) -> Vec<Point> {
    scene
        .marks
        .iter()
        .find_map(|mark| match mark {
            Mark::Path {
                commands,
                stroke: Some(stroke),
                fill: None,
            } if stroke.color == Color::Series(index) && commands.len() > 1 => Some(
                commands
                    .iter()
                    .filter_map(|c| match c {
                        Command::Move(p) | Command::Line(p) => Some(*p),
                        _ => None,
                    })
                    .collect(),
            ),
            _ => None,
        })
        .unwrap()
}

fn text_at(scene: &Scene, wanted: &str) -> Point {
    scene
        .marks
        .iter()
        .find_map(|mark| match mark {
            Mark::Text { text, at, .. } if text == wanted => Some(*at),
            _ => None,
        })
        .unwrap_or_else(|| panic!("{wanted}: {:?}", texts(scene)))
}

#[test]
fn a_pie_chart_has_a_slice_and_a_legend_entry_for_each_value() {
    let scene = scene("pie title Time\n  \"think\" : 45\n  \"tiny\" : 0.2\n  \"write\" : 55");
    assert_eq!(
        texts(&scene),
        ["45%", "55%", "think", "tiny", "write", "Time"]
    );
    // A slice and the square of the legend. A value under 1% has no slice.
    assert_eq!([0, 1, 2].map(|i| filled(&scene, i).len()), [2, 1, 2]);
    // The first slice starts at twelve o'clock and goes clockwise.
    let [
        Command::Move(middle),
        Command::Line(top),
        Command::Arc { to, .. },
        ..,
    ] = filled(&scene, 0)[0]
    else {
        panic!("not a slice: {:?}", filled(&scene, 0)[0]);
    };
    assert!((top.0 - middle.0).abs() < 0.01 && top.1 < middle.1);
    assert!(to.0 > middle.0);
}

#[test]
fn a_pie_chart_shows_its_whole_circle() {
    for values in ["\"a\" : 5", "\"a\" : 90\n  \"b\" : 10"] {
        let scene = scene(&format!("pie\n  {values}"));
        let [Command::Move((x, y)), Command::Line((_, top)), ..] = filled(&scene, 0)[0] else {
            panic!("not a slice: {:?}", filled(&scene, 0)[0]);
        };
        let radius = y - top;
        assert!(
            x - radius >= 0.0
                && x + radius <= scene.width
                && y - radius >= 0.0
                && y + radius <= scene.height,
            "{values}: {radius} around {x} {y} in {} x {}",
            scene.width,
            scene.height
        );
    }
}

#[test]
fn a_pie_chart_with_show_data_shows_its_values() {
    let scene = scene("pie showData\n  \"think\" : 45\n  \"write\" : 2.5");
    let texts = texts(&scene);
    assert!(
        texts.contains(&"think [45]") && texts.contains(&"write [2.5]"),
        "{texts:?}"
    );
}

#[test]
fn a_bar_chart_has_a_bar_for_each_value_above_its_name() {
    let scene = scene(
        "xychart-beta\n  title \"Sessions\"\n  x-axis [Jan, Feb]\n  y-axis \"count\" 0 --> 20\n  \
         bar [5, 10]",
    );
    let bars = bars(&scene, 0);
    let [jan, feb] = bars[..] else {
        panic!("{bars:?}");
    };
    assert!((jan.3 - feb.3).abs() < 0.01, "one floor: {bars:?}");
    let height = |b: (f64, f64, f64, f64)| b.3 - b.1;
    // Mermaid's scale starts a little above the floor, so twice the value is not quite twice the bar.
    assert!(height(feb) / height(jan) > 1.8, "{bars:?}");
    for (name, bar) in [("Jan", jan), ("Feb", feb)] {
        let at = text_at(&scene, name);
        assert!(at.0 > bar.0 && at.0 < bar.2 && at.1 > bar.3, "{name}");
    }
    // GPUI has no rotated text, so the title of the y axis is a line of its own, under that of the
    // chart and over everything else.
    let (title, axis) = (text_at(&scene, "Sessions"), text_at(&scene, "count"));
    assert!(title.1 + 16.0 <= axis.1, "{title:?} {axis:?}");
    assert!(axis.1 + 12.0 <= text_at(&scene, "20").1, "{axis:?}");
    assert!(axis.0 >= 0.0 && title.1 >= 0.0);
}

#[test]
fn a_line_chart_goes_through_its_values_in_order() {
    let scene = scene("xychart-beta\n  x-axis [a, b, c]\n  y-axis 0 --> 10\n  line [2, 8, 5]");
    let points = line(&scene, 0);
    assert_eq!(points.len(), 3);
    assert!(points[1].1 < points[2].1 && points[2].1 < points[0].1);
    assert!((points[0].0 - text_at(&scene, "a").0).abs() < 1.0);
}

#[test]
fn the_series_of_an_xy_chart_differ_in_color_and_the_legend_follows() {
    let scene = scene(
        "xychart-beta\n  x-axis [a, b]\n  bar \"first\" [5, 9]\n  line [3, 8]\n  line \"third\" [1, 2]",
    );
    assert_eq!(bars(&scene, 0).len(), 2);
    assert_eq!(line(&scene, 1).len(), 2);
    assert_eq!(line(&scene, 2).len(), 2);
    // The marker of each named series, beside its name.
    let marker = |index: usize| {
        scene.marks.iter().any(|mark| {
            let Mark::Path {
                commands,
                fill,
                stroke,
            } = mark
            else {
                return false;
            };
            let Some(Command::Move(at)) = commands.first() else {
                return false;
            };
            let colored = *fill == Some(Color::Series(index))
                || stroke.is_some_and(|s| s.color == Color::Series(index));
            colored
                && at.0 < text_at(&scene, ["first", "", "third"][index]).0
                && (at.1 - text_at(&scene, ["first", "", "third"][index]).1).abs() < 8.0
        })
    };
    assert!(marker(0) && marker(2));
}

#[test]
fn a_state_diagram_has_its_states_and_transitions_in_place() {
    let scene = scene(
        "stateDiagram-v2\n  [*] --> Idle\n  Idle --> Busy : go\n  Busy --> Busy : tick\n  \
         Busy --> [*]",
    );
    let (start, end) = (node(&scene, "root_start"), node(&scene, "root_end"));
    let (idle, busy) = (node(&scene, "Idle"), node(&scene, "Busy"));
    assert!(start.bounds.y < idle.bounds.y && idle.bounds.y < busy.bounds.y);
    assert!(busy.bounds.y < end.bounds.y);
    assert!(on_border(idle, edge(&scene, "Idle", "Busy").points[0]));
    assert!(on_border(busy, edge(&scene, "Busy", "Busy").points[0]));
    let mut texts = texts(&scene);
    texts.sort();
    assert_eq!(texts, ["Busy", "Idle", "go", "tick"]);
    // A dot to start from, and a ring around a dot to end at.
    let foreground = |fill| fill == Some(Color::Foreground);
    let dots = |node: &Node| {
        let b = node.bounds;
        scene
            .marks
            .iter()
            .filter(|mark| {
                matches!(mark, Mark::Path { commands, fill, .. }
                if foreground(*fill) && matches!(commands[0], Command::Move((x, y))
                    if x >= b.x && x <= b.x + b.width && y >= b.y && y <= b.y + b.height))
            })
            .count()
    };
    assert_eq!((dots(start), dots(end)), (1, 1));
    assert_eq!(
        colors(&scene, "root_end", "go").0,
        Color::Background,
        "no ring"
    );
}

#[test]
fn a_self_transition_starts_and_ends_on_its_state() {
    for source in [
        "stateDiagram-v2\n  Draft --> Draft : edit\n  Draft --> c",
        "stateDiagram-v2\n  direction LR\n  Draft --> Draft : edit\n  Draft --> c",
        "stateDiagram-v2\n  direction LR\n  state Draft {\n    a --> b\n  }\n  Draft --> Draft",
    ] {
        let scene = scene(source);
        let points = &edge(&scene, "Draft", "Draft").points;
        let draft = node(&scene, "Draft");
        for point in [points[0], points[points.len() - 1]] {
            assert!(on_border(draft, point), "{points:?} {:?}", draft.bounds);
        }
    }
}

#[test]
fn composite_states_hold_their_states_under_their_titles() {
    let scene =
        scene("stateDiagram-v2\n  state Outer {\n    state Inner {\n      a --> b\n    }\n  }");
    let inside = |inner: &str, outer: &str| {
        let (i, o) = (node(&scene, inner).bounds, node(&scene, outer).bounds);
        assert!(
            i.x >= o.x && i.x + i.width <= o.x + o.width,
            "{inner} {outer}"
        );
        assert!(
            i.y >= o.y && i.y + i.height <= o.y + o.height,
            "{inner} {outer}"
        );
    };
    inside("Inner", "Outer");
    inside("a", "Inner");
    inside("b", "Inner");
    assert!(texts(&scene).contains(&"Outer") && texts(&scene).contains(&"Inner"));
    // The outer box first, so that it covers nothing.
    let ids: Vec<_> = scene.nodes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(ids[..2], ["Outer", "Inner"], "{ids:?}");
}

#[test]
fn an_empty_composite_state_is_an_ordinary_state() {
    for (body, name) in [
        ("state C { }", "C"),
        ("state C {\n  }", "C"),
        ("state C {\n    %% later\n  }", "C"),
        ("state \"Long { } name\" as C { }", "Long { } name"),
        ("state Outer {\n    state C {\n    }\n  }", "C"),
    ] {
        let scene = scene(&format!(
            "stateDiagram-v2\n  {body}\n  [*] --> C\n  C --> D : {{ }}"
        ));
        let c = node(&scene, "C");
        assert!(c.bounds.height > 24.0, "{body}: {:?}", c.bounds);
        let into = edge(&scene, "C", "D").points[0];
        assert!(on_border(c, into), "{body}: {into:?} {:?}", c.bounds);
        let texts = texts(&scene);
        assert!(texts.contains(&name) && texts.contains(&"{ }"), "{texts:?}");
    }
    // A note keeps its braces.
    let scene =
        scene("stateDiagram-v2\n  a --> b\n  note right of a\n    state x {\n    }\n  end note");
    assert!(texts(&scene).contains(&"state x {"), "{:?}", texts(&scene));
}

#[test]
fn a_state_has_its_descriptions_and_notes() {
    let scene = scene(
        "stateDiagram-v2\n  state \"Long name\" as A\n  B : title\n  B : body\n  A --> B\n  \
         note right of A\n    first\n    second\n  end note",
    );
    for text in ["Long name", "title", "body", "first", "second"] {
        assert!(texts(&scene).contains(&text), "{text}: {:?}", texts(&scene));
    }
    assert!(text_at(&scene, "title").1 < text_at(&scene, "body").1);
    assert!(scene.marks.iter().any(|mark| matches!(
        mark,
        Mark::Path {
            fill: Some(Color::Note),
            ..
        }
    )));
    // The box around a note and its state is not drawn.
    assert_eq!(scene.nodes.len(), 3);
}

#[test]
fn a_choice_a_fork_and_a_join_have_their_shapes() {
    let scene = scene(
        "stateDiagram-v2\n  state c <<choice>>\n  state f <<fork>>\n  state j <<join>>\n  \
         c --> f\n  f --> a\n  f --> b\n  a --> j\n  b --> j",
    );
    assert!(texts(&scene).iter().all(|t| *t == "a" || *t == "b"));
    assert!(
        paths_in(&scene, node(&scene, "c"))
            .iter()
            .any(|path| matches!(
                path,
                [
                    Command::Move(_),
                    Command::Line(_),
                    Command::Line(_),
                    Command::Line(_),
                    Command::Close
                ]
            ))
    );
    for id in ["f", "j"] {
        let bar = node(&scene, id).bounds;
        assert!(bar.width > 3.0 * bar.height, "{bar:?}");
        assert!(paths_in(&scene, node(&scene, id)).iter().any(|path| {
            scene.marks.iter().any(|mark| {
                matches!(mark,
                Mark::Path { commands, fill: Some(Color::Foreground), .. } if commands == path)
            })
        }));
    }
}

#[test]
fn the_focus_of_a_state_diagram_stands_out_without_a_class_of_its_own() {
    let scene = scene(
        "stateDiagram-v2\n  a:::focus --> b\n  b --> c\n  class c focus\n  \
         classDef hot fill:#fde8d8\n  class b hot",
    );
    let focus = (Color::Primary, Color::PrimaryForeground);
    assert_eq!(colors(&scene, "a", "a"), focus);
    assert_eq!(colors(&scene, "b", "b").0, Color::Rgb(0xfde8d8));
    assert_eq!(colors(&scene, "c", "c"), focus);
}

#[test]
fn a_focused_state_with_a_name_of_its_own_is_one_state_under_that_name() {
    for source in [
        "stateDiagram-v2\n  state \"Name\" as C:::focus\n  a --> C",
        "stateDiagram-v2\n  state \"Name\" as C:::focus {\n  }\n  a --> C",
        "stateDiagram-v2\n  state \"Name\" as C:::focus\n  state Out {\n    a --> C\n  }",
    ] {
        let scene = scene(source);
        let mut texts = texts(&scene);
        texts.retain(|text| *text != "Out");
        texts.sort();
        assert_eq!(texts, ["Name", "a"], "{source}");
        assert_eq!(
            colors(&scene, "C", "Name"),
            (Color::Primary, Color::PrimaryForeground),
            "{source}"
        );
    }
    // With states of its own it is a composite, whose border carries the focus.
    let scene = scene("stateDiagram-v2\n  state \"Name\" as C:::focus {\n    a --> b\n  }");
    let mut texts = texts(&scene);
    texts.sort();
    assert_eq!(texts, ["Name", "a", "b"]);
    assert!(scene.marks.iter().any(|mark| matches!(
        mark,
        Mark::Path { stroke: Some(stroke), .. } if stroke.color == Color::Primary && stroke.width == 3.0
    )));
}

#[test]
fn two_transitions_of_a_state_to_itself_show_both_labels() {
    for source in [
        "stateDiagram-v2\n  A --> A : one\n  A --> A : two\n  A --> b",
        "stateDiagram-v2\n  direction LR\n  A --> A : one\n  A --> A : two\n  A --> b",
        "stateDiagram-v2\n  A --> A : one\n  b --> b : three\n  A --> A : two\n  A --> b",
    ] {
        let scene = scene(source);
        for label in ["one", "two"] {
            assert!(texts(&scene).contains(&label), "{label}: {source}");
        }
        assert_ne!(text_at(&scene, "one"), text_at(&scene, "two"), "{source}");
    }
}

#[test]
fn a_shape_without_an_outline_does_not_fail_its_flowchart() {
    let scene = scene(
        "flowchart TD\n  A@{ shape: brace, label: \"why\" } --> B@{ shape: text, label: \"note\" }\n  \
         B --> C@{ icon: \"fa:user\", label: \"who\" }\n  C --> D@{ img: \"https://x/y.png\", label: \"pic\" }",
    );
    assert_eq!(texts(&scene), ["why", "note", "who", "pic"]);
    assert_eq!(scene.edges.len(), 3);
}

#[test]
fn an_er_diagram_has_its_entities_and_their_attributes_in_aligned_columns() {
    let scene = scene(
        "erDiagram\n  CUSTOMER {\n    string email PK, UK \"to sign in\"\n    int age\n  }\n  \
         LINE[\"Order line\"]",
    );
    assert_eq!(
        texts(&scene),
        [
            "CUSTOMER",
            "string",
            "email",
            "PK, UK",
            "to sign in",
            "int",
            "age",
            "Order line"
        ]
    );
    let x = |text: &str| text_at(&scene, text).0;
    let y = |text: &str| text_at(&scene, text).1;
    assert_eq!(x("string"), x("int"));
    assert_eq!(x("email"), x("age"));
    assert!(x("string") < x("email") && x("email") < x("PK, UK") && x("PK, UK") < x("to sign in"));
    assert!(y("CUSTOMER") < y("email") && y("email") < y("age"));
    let b = node(&scene, "CUSTOMER").bounds;
    assert!(x("to sign in") + 10.0 * 0.55 * 16.0 <= b.x + b.width);
    assert!(y("age") < b.y + b.height);
}

/// The mark of one end of a relationship, told by what is drawn within reach of it.
fn crow_foot(scene: &Scene, at: Point) -> (usize, usize) {
    let near = |(x, y): Point| (x - at.0).hypot(y - at.1) < 25.0;
    let (mut circles, mut strokes) = (0, 0);
    for mark in &scene.marks {
        let Mark::Path { commands, .. } = mark else {
            continue;
        };
        match commands[..] {
            [Command::Move(a), Command::Line(b)] if near(a) && near(b) => strokes += 1,
            [Command::Move(a), Command::Arc { .. }, ..] if near(a) => circles += 1,
            _ => {}
        }
    }
    (circles, strokes)
}

#[test]
fn an_er_relationship_shows_its_name_and_the_count_at_each_end() {
    // Circles and straight strokes: a bar for one, a circle for none, three toes for many.
    for (left, right, from, to) in [
        ("||", "o|", (0, 2), (1, 1)),
        ("}|", "o{", (0, 4), (1, 3)),
        ("|o", "|{", (1, 1), (0, 4)),
        ("}o", "||", (1, 3), (0, 2)),
    ] {
        let scene = scene(&format!("erDiagram\n  A {left}--{right} B : has"));
        let points = &edge(&scene, "A", "B").points;
        let (start, end) = (points[0], points[points.len() - 1]);
        assert!(on_border(node(&scene, "A"), start) && on_border(node(&scene, "B"), end));
        assert_eq!(
            (crow_foot(&scene, start), crow_foot(&scene, end)),
            (from, to),
            "{left}--{right}"
        );
        assert!(texts(&scene).contains(&"has"));
    }
}

#[test]
fn an_er_relationship_that_identifies_nothing_is_dashed() {
    let dashed = |source: &str| {
        scene(source)
            .marks
            .iter()
            .filter(|mark| matches!(mark, Mark::Path { stroke: Some(s), .. } if s.dashed))
            .count()
    };
    assert_eq!(dashed("erDiagram\n  A ||--|| B : x"), 0);
    assert_eq!(dashed("erDiagram\n  A ||..|| B : x"), 1);
}

#[test]
fn an_er_relationship_of_an_entity_to_itself_is_drawn() {
    let scene = scene("erDiagram\n  NODE ||--o{ NODE : parent");
    assert_eq!(scene.nodes.len(), 1);
    // One line, from the entity and back to it.
    assert_eq!(scene.edges.len(), 1);
    let points = &edge(&scene, "NODE", "NODE").points;
    for end in [points[0], points[points.len() - 1]] {
        assert!(on_border(node(&scene, "NODE"), end), "{end:?}");
    }
    assert!(texts(&scene).contains(&"parent"));
}

#[test]
fn the_focus_of_an_er_diagram_fills_its_name_and_leaves_its_attributes_readable() {
    for source in [
        "erDiagram\n  A:::focus {\n    int id\n  }\n  B",
        "erDiagram\n  A {\n    int id\n  }\n  B\n  class A focus",
    ] {
        let scene = scene(source);
        assert_eq!(
            colors(&scene, "A", "A"),
            (Color::Primary, Color::PrimaryForeground)
        );
        assert_eq!(colors(&scene, "A", "id").1, Color::Foreground);
        assert_eq!(
            colors(&scene, "B", "B"),
            (Color::Background, Color::Foreground)
        );
    }
}

#[test]
fn a_subgraph_of_an_er_diagram_is_drawn_around_its_entities() {
    let scene = scene("erDiagram\n  subgraph sales [Sales]\n    A ||--|| B : x\n  end");
    assert!(texts(&scene).contains(&"Sales"));
}

#[test]
fn a_diagram_with_nothing_in_it_says_so() {
    for source in [
        "flowchart TD",
        "sequenceDiagram",
        "pie",
        "xychart-beta",
        "erDiagram",
        "stateDiagram-v2\n",
    ] {
        assert_eq!(
            diagram::build(source, measure()).unwrap_err(),
            "there is nothing to draw",
            "{source:?}"
        );
    }
}

#[test]
fn a_panic_while_a_diagram_is_laid_out_is_an_error_of_that_diagram() {
    let panics: Measure = Arc::new(|_, _, _| panic!("as the library might"));
    for source in [
        "flowchart TD\n  A[a] --> B[b]",
        "sequenceDiagram\n  A->>B: hi",
    ] {
        assert!(diagram::build(source, panics.clone()).is_err(), "{source}");
    }
}

#[test]
fn what_is_no_diagram_that_ahi_draws_is_an_error() {
    for source in [
        "flowchart TD\n  A[start] -->",
        "sequenceDiagram\n  A->>",
        "pie\n  \"a\": x",
        "gantt\n  title t",
        "not a diagram",
        "",
    ] {
        let error = diagram::build(source, measure()).unwrap_err();
        assert!(!error.is_empty(), "{source:?}");
    }
}

/// The node that `json` reads as.
fn read(json: &str) -> Part {
    mockup::parse(json).unwrap().0
}

fn item(label: &str) -> Item {
    Item {
        label: label.into(),
        icon: None,
        status: None,
        tone: None,
        actions: Vec::new(),
        open: true,
        children: Vec::new(),
    }
}

#[test]
fn a_mockup_fence_is_a_block() {
    assert_eq!(
        blocks("```mockup\n{}\n```\n\n```mockup\n{"),
        [
            Block::Mockup {
                source: "{}".into(),
                closed: true
            },
            Block::Mockup {
                source: "{".into(),
                closed: false
            },
        ]
    );
}

#[test]
fn a_mockup_has_the_nodes_of_its_json() {
    let mockup = read(
        r#"{"type": "col", "width": 240, "children": [
            {"type": "row", "children": [
                {"type": "icon", "name": "bot", "tone": "info"},
                {"type": "text", "text": "Spaces", "tone": "muted"},
                {"type": "badge", "label": "3", "tone": "warning"},
                {"type": "button", "label": "New", "icon": "plus", "tone": "success"}
            ]},
            {"type": "separator"},
            {"type": "box", "children": [{"type": "tree", "children": [
                {"label": "ahi", "icon": "folder", "status": "needs you", "tone": "danger",
                 "actions": [{"icon": "x", "label": "Close"}], "open": false,
                 "children": [{"label": "Claude"}]}
            ]}]}
        ]}"#,
    );
    let head = Part::Row {
        width: None,
        children: vec![
            Part::Icon {
                name: "bot".into(),
                tone: Some(Tone::Info),
            },
            Part::Text {
                text: "Spaces".into(),
                tone: Some(Tone::Muted),
            },
            Part::Badge {
                label: "3".into(),
                tone: Some(Tone::Warning),
            },
            Part::Button(Button {
                label: "New".into(),
                icon: Some("plus".into()),
                tone: Some(Tone::Success),
            }),
        ],
    };
    let space = Item {
        icon: Some("folder".into()),
        status: Some("needs you".into()),
        tone: Some(Tone::Danger),
        actions: vec![Button {
            label: "Close".into(),
            icon: Some("x".into()),
            tone: None,
        }],
        open: false,
        children: vec![item("Claude")],
        ..item("ahi")
    };
    assert_eq!(
        mockup,
        Part::Col {
            width: Some(240.),
            children: vec![
                head,
                Part::Separator,
                Part::Box {
                    width: None,
                    children: vec![Part::Tree(vec![space])]
                },
            ],
        }
    );
}

#[test]
fn a_mockup_has_windows_tabs_and_controls() {
    let mockup = read(
        r#"{"type": "window", "title": "Settings", "width": 420, "children": [
            {"type": "tabs", "children": [
                {"label": "General", "children": [{"type": "separator"}]},
                {"label": "Agents", "active": true, "children": [
                    {"type": "input", "label": "Name", "value": "ahi", "placeholder": "a name"},
                    {"type": "select", "label": "Theme", "value": "Dark"},
                    {"type": "checkbox", "label": "Sound", "checked": true},
                    {"type": "radio", "label": "Never"},
                    {"type": "switch", "label": "Update", "checked": true}
                ]}
            ]}
        ]}"#,
    );
    let controls = vec![
        Part::Input {
            label: "Name".into(),
            value: "ahi".into(),
            placeholder: "a name".into(),
        },
        Part::Select {
            label: "Theme".into(),
            value: "Dark".into(),
        },
        Part::Checkbox {
            label: "Sound".into(),
            checked: true,
        },
        Part::Radio {
            label: "Never".into(),
            checked: false,
        },
        Part::Switch {
            label: "Update".into(),
            checked: true,
        },
    ];
    assert_eq!(
        mockup,
        Part::Window {
            title: "Settings".into(),
            width: Some(420.),
            children: vec![Part::Tabs {
                selected: 1,
                tabs: vec![
                    Tab {
                        label: "General".into(),
                        children: vec![Part::Separator],
                    },
                    Tab {
                        label: "Agents".into(),
                        children: controls,
                    },
                ],
            }],
        }
    );
}

#[test]
fn the_first_tab_is_selected_unless_another_is_active() {
    for (json, expected) in [
        (r#"[{"label": "a"}, {"label": "b"}]"#, 0),
        (r#"[{"label": "a"}, {"label": "b", "active": "yes"}]"#, 0),
        (
            r#"[{"label": "a"}, {"label": "b", "active": true}, {"active": true}]"#,
            1,
        ),
        ("[]", 0),
    ] {
        let Part::Tabs { selected, .. } =
            read(&format!(r#"{{"type": "tabs", "children": {json}}}"#))
        else {
            panic!("no tabs: {json}");
        };
        assert_eq!(selected, expected, "{json}");
    }
}

#[test]
fn an_unknown_type_keeps_only_its_children() {
    let text = Part::Text {
        text: "in".into(),
        tone: None,
    };
    for json in [
        r#"{"type": "carousel", "label": "no", "children": [{"type": "text", "text": "in"}]}"#,
        r#"{"children": [{"type": "text", "text": "in"}]}"#,
    ] {
        assert_eq!(read(json), Part::Unknown(vec![text.clone()]), "{json}");
    }
}

#[test]
fn what_cannot_be_used_is_ignored() {
    assert_eq!(
        read(
            r##"{"type": "row", "width": "wide", "color": "red", "children": [
                {"type": "badge", "label": 3, "tone": "#ff0000"},
                "loose", null
            ]}"##
        ),
        Part::Row {
            width: None,
            children: vec![Part::Badge {
                label: String::new(),
                tone: None
            }],
        }
    );
    assert_eq!(
        read(
            r#"{"type": "tree", "children": [
                {"label": "a", "open": "no", "actions": "x", "children": {}}
            ]}"#
        ),
        Part::Tree(vec![item("a")])
    );
}

#[test]
fn json_that_cannot_be_read_says_where() {
    let why = mockup::parse("{\n  \"type\": row\n}").unwrap_err();
    assert!(why.contains("line 2 column 11"), "{why}");
    for json in ["[]", "\"row\"", "3"] {
        assert!(mockup::parse(json).is_err(), "{json}");
    }
    assert_eq!(mockup::parse("{}"), Ok(Mockup(Part::Unknown(Vec::new()))));
}

#[test]
fn the_blocks_that_cannot_be_drawn_are_listed_in_order_by_kind() {
    let markdown = "```mermaid\nflowchart TD\nA-->B\n```\n\n```mockup\n[]\n```\n\n\
                    ```layers\n{\"layers\": []}\n```\n\n```json\n{\n```\n\n\
                    - one\n\n  ```mermaid\n  classDiagram\n  class A\n  ```\n\n\
                    ```mockup\n{}\n```\n\n```mockup\n{\"type\": \"row\"";
    let found = unreadable_blocks([markdown]);
    assert_eq!(found.len(), 4, "{found:?}");
    assert!(found[0].starts_with("Mockup 1: "), "{found:?}");
    assert_eq!(found[1], "Layers 1: `layers` is empty");
    assert!(found[2].starts_with("Diagram 2: "), "{found:?}");
    // A kind that ahi does not draw: the Agent can choose another.
    assert!(found[2].contains("flowcharts"), "{found:?}");
    // The Agent never closed this one.
    assert!(found[3].starts_with("Mockup 3: "), "{found:?}");
    assert!(unreadable_blocks(["```mockup\n{}"]).is_empty());
}

#[test]
fn a_reply_has_a_block_for_each_layers_fence() {
    assert_eq!(
        blocks("```layers\n{}\n```\n\n```layers\n{\"layers\""),
        [
            Block::Layers {
                source: "{}".into(),
                closed: true
            },
            Block::Layers {
                source: "{\"layers\"".into(),
                closed: false
            },
        ]
    );
}

#[test]
fn layers_are_read_from_the_top_with_their_notes_items_and_focus() {
    let read = layers::parse(
        r#"{"title": "ignored", "layers": [
            {"label": "UI", "note": "GPUI", "color": "red",
             "items": ["Window", {"label": "Pane", "focus": true}, {"label": "Tab"}]},
            {"label": "Store"}
        ]}"#,
    );
    let part = |label: &str, focus| Chip {
        label: label.into(),
        focus,
    };
    assert_eq!(
        read,
        Ok(Layers {
            layers: vec![
                Layer {
                    label: "UI".into(),
                    note: Some("GPUI".into()),
                    items: vec![
                        part("Window", false),
                        part("Pane", true),
                        part("Tab", false)
                    ],
                },
                Layer {
                    label: "Store".into(),
                    note: None,
                    items: Vec::new(),
                },
            ],
        })
    );
}

#[test]
fn layers_that_cannot_be_read_say_where() {
    for (json, why) in [
        ("{\n  \"layers\": x\n}", "line 2 column 13"),
        ("{}", "`layers`"),
        (r#"{"layers": []}"#, "`layers`"),
        (r#"{"layers": [{"items": ["a"]}]}"#, "missing field `label`"),
        (r#"{"layers": [{"label": "a", "items": [3]}]}"#, "line 1"),
    ] {
        let error = layers::parse(json).unwrap_err();
        assert!(error.contains(why), "{json}: {error}");
    }
}

#[test]
fn the_example_of_the_syntax_of_layers_can_be_read() {
    let [
        Block::Layers {
            source,
            closed: true,
        },
    ] = &blocks(layers::SYNTAX)[..]
    else {
        panic!("no example: {}", layers::SYNTAX);
    };
    layers::parse(source).unwrap();
}
