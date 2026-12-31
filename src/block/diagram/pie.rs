use merman::model::families::pie::PieDiagramModel;
use serde::Deserialize;

use super::{Align, Color, Command, Draft, Point, Rect, TEXT, stroke};

const TITLE: f64 = 20.0;
const SWATCH: f64 = 18.0;

/// Around `center_x`, `center_y`: the places of the texts and of the legend are relative to it.
#[derive(Deserialize)]
pub(super) struct Layout {
    title: Option<String>,
    center_x: f64,
    center_y: f64,
    radius: f64,
    legend_x: f64,
    slices: Vec<Slice>,
    legend_items: Vec<LegendItem>,
}

/// The angles are clockwise from twelve o'clock.
#[derive(Deserialize)]
struct Slice {
    label: String,
    start_angle: f64,
    end_angle: f64,
    percent: i64,
    text_x: f64,
    text_y: f64,
}

#[derive(Deserialize)]
struct LegendItem {
    label: String,
    value: f64,
    y: f64,
}

pub(super) fn draw(draft: &mut Draft, layout: &Layout, model: &PieDiagramModel) {
    let (x, y, radius) = (layout.center_x, layout.center_y, layout.radius);
    let at = |angle: f64| -> Point { (x + radius * angle.sin(), y - radius * angle.cos()) };
    let arc = |to| Command::Arc {
        radii: (radius, radius),
        large: false,
        sweep: true,
        to,
    };
    // A slice has the color of its legend entry, and values too small for a slice keep theirs.
    let color = |label: &str| {
        let index = layout.legend_items.iter().position(|i| i.label == label);
        Color::Series(index.unwrap_or_default())
    };
    for slice in &layout.slices {
        let (start, end) = (slice.start_angle, slice.end_angle);
        // Two arcs, so that a slice of more than half is not ambiguous.
        let commands = vec![
            Command::Move((x, y)),
            Command::Line(at(start)),
            arc(at((start + end) / 2.0)),
            arc(at(end)),
            Command::Close,
        ];
        draft.path(
            commands,
            Some(color(&slice.label)),
            stroke(Color::Background, 2.0),
        );
    }
    for slice in &layout.slices {
        draft.line_of_text(
            (x + slice.text_x, y + slice.text_y),
            &format!("{}%", slice.percent),
            TEXT,
            Color::Background,
            Align::Center,
        );
    }
    let left = x + layout.legend_x;
    for (index, item) in layout.legend_items.iter().enumerate() {
        let swatch = Rect {
            x: left,
            y: y + item.y,
            width: SWATCH,
            height: SWATCH,
        };
        draft.rect(swatch, 0.0, Some(Color::Series(index)), None);
        let label = if model.show_data {
            format!("{} [{}]", item.label, item.value)
        } else {
            item.label.clone()
        };
        draft.line_of_text(
            (left + SWATCH + 6.0, swatch.y + SWATCH / 2.0),
            &label,
            TEXT,
            Color::Foreground,
            Align::Left,
        );
    }
    if let Some(title) = &layout.title {
        draft.line_of_text(
            (x, y - radius - TITLE),
            title,
            TITLE,
            Color::Foreground,
            Align::Center,
        );
    }
}
