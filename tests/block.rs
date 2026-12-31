//! Markdown in, Blocks out, and for a diagram its nodes, edges and coordinates, or an error.

use std::sync::Arc;

use hai::block::diagram::{self, Color, Command, Edge, Mark, Measure, Node, Point, Scene};
use hai::block::{Block, blocks};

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
        "sequenceDiagram\n  autonumber\n  actor U as User\n  participant H as hai\n  \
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
        "User", "hai", "hello", "a note", "loop", "[again]", "chunk", "think", "1", "3",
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

#[test]
fn what_is_no_flowchart_or_sequence_diagram_is_an_error() {
    for source in [
        "flowchart TD\n  A[start] -->",
        "sequenceDiagram\n  A->>",
        "pie\n  \"a\": 1",
        "gantt\n  title t",
        "not a diagram",
        "",
    ] {
        let error = diagram::build(source, measure()).unwrap_err();
        assert!(!error.is_empty(), "{source:?}");
    }
}
