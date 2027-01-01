//! The Mockup that an Agent writes as nested JSON, read leniently: what cannot be used is ignored.

use serde_json::{Map, Value};

use crate::language::tr;

#[derive(Clone, Debug, PartialEq)]
pub struct Mockup(pub Node);

/// One node, by its `type`. A `width` is in pixels.
#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Row {
        width: Option<f32>,
        children: Vec<Node>,
    },
    Col {
        width: Option<f32>,
        children: Vec<Node>,
    },
    Box {
        width: Option<f32>,
        children: Vec<Node>,
    },
    Window {
        title: String,
        width: Option<f32>,
        children: Vec<Node>,
    },
    Tabs {
        tabs: Vec<Tab>,
        /// The tab that shows: the first `active` one, or else the first.
        selected: usize,
    },
    Separator,
    Tree(Vec<Item>),
    Button(Button),
    Input {
        label: String,
        value: String,
        /// Shows while there is no value.
        placeholder: String,
    },
    Select {
        label: String,
        value: String,
    },
    Checkbox {
        label: String,
        checked: bool,
    },
    Radio {
        label: String,
        checked: bool,
    },
    Switch {
        label: String,
        checked: bool,
    },
    Text {
        text: String,
        tone: Option<Tone>,
    },
    Badge {
        label: String,
        tone: Option<Tone>,
    },
    Icon {
        /// A Lucide name, which may be of none.
        name: String,
        tone: Option<Tone>,
    },
    /// A type that ahi does not know, drawn as its children alone.
    Unknown(Vec<Node>),
}

/// The look of a button, which cannot be pressed.
#[derive(Clone, Debug, PartialEq)]
pub struct Button {
    pub label: String,
    pub icon: Option<String>,
    pub tone: Option<Tone>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub label: String,
    pub icon: Option<String>,
    pub status: Option<String>,
    pub tone: Option<Tone>,
    pub actions: Vec<Button>,
    /// Whether it starts unfolded.
    pub open: bool,
    pub children: Vec<Item>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tab {
    pub label: String,
    pub children: Vec<Node>,
}

/// A color, named by what it means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Success,
    Warning,
    Danger,
    Info,
    Muted,
}

/// Reads the JSON of a Mockup. It fails only for what is not JSON, or not an object at the top.
pub fn parse(source: &str) -> Result<Mockup, String> {
    match serde_json::from_str(source) {
        Ok(Value::Object(object)) => Ok(Mockup(node(&object))),
        Ok(_) => Err(tr(
            "The top level is not an object (line 1 column 1)",
            "맨 위가 객체가 아닙니다 (line 1 column 1)",
        )
        .to_string()),
        Err(error) => Err(error.to_string()),
    }
}

fn node(object: &Map<String, Value>) -> Node {
    let width = object
        .get("width")
        .and_then(Value::as_f64)
        .map(|width| width as f32);
    let children = || each(object, "children", node);
    let text = |key| string(object, key).unwrap_or_default();
    let tone = tone(object);
    let checked = flag(object, "checked").unwrap_or(false);
    match object.get("type").and_then(Value::as_str) {
        Some("row") => Node::Row {
            width,
            children: children(),
        },
        Some("col") => Node::Col {
            width,
            children: children(),
        },
        Some("box") => Node::Box {
            width,
            children: children(),
        },
        Some("window") => Node::Window {
            title: text("title"),
            width,
            children: children(),
        },
        Some("tabs") => {
            let tabs = each(object, "children", |tab| {
                let active = flag(tab, "active").unwrap_or(false);
                let tab = Tab {
                    label: string(tab, "label").unwrap_or_default(),
                    children: each(tab, "children", node),
                };
                (active, tab)
            });
            Node::Tabs {
                selected: tabs.iter().position(|(active, _)| *active).unwrap_or(0),
                tabs: tabs.into_iter().map(|(_, tab)| tab).collect(),
            }
        }
        Some("separator") => Node::Separator,
        Some("tree") => Node::Tree(each(object, "children", item)),
        Some("button") => Node::Button(button(object)),
        Some("input") => Node::Input {
            label: text("label"),
            value: text("value"),
            placeholder: text("placeholder"),
        },
        Some("select") => Node::Select {
            label: text("label"),
            value: text("value"),
        },
        Some("checkbox") => Node::Checkbox {
            label: text("label"),
            checked,
        },
        Some("radio") => Node::Radio {
            label: text("label"),
            checked,
        },
        Some("switch") => Node::Switch {
            label: text("label"),
            checked,
        },
        Some("text") => Node::Text {
            text: text("text"),
            tone,
        },
        Some("badge") => Node::Badge {
            label: text("label"),
            tone,
        },
        Some("icon") => Node::Icon {
            name: text("name"),
            tone,
        },
        _ => Node::Unknown(children()),
    }
}

fn button(object: &Map<String, Value>) -> Button {
    Button {
        label: string(object, "label").unwrap_or_default(),
        icon: string(object, "icon"),
        tone: tone(object),
    }
}

fn item(object: &Map<String, Value>) -> Item {
    Item {
        label: string(object, "label").unwrap_or_default(),
        icon: string(object, "icon"),
        status: string(object, "status"),
        tone: tone(object),
        actions: each(object, "actions", button),
        open: flag(object, "open").unwrap_or(true),
        children: each(object, "children", item),
    }
}

/// The objects of the array `key`, each read by `read`.
fn each<T>(object: &Map<String, Value>, key: &str, read: fn(&Map<String, Value>) -> T) -> Vec<T> {
    let values = object.get(key).and_then(Value::as_array);
    values
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .map(read)
        .collect()
}

fn string(object: &Map<String, Value>, key: &str) -> Option<String> {
    object.get(key)?.as_str().map(str::to_string)
}

fn flag(object: &Map<String, Value>, key: &str) -> Option<bool> {
    object.get(key)?.as_bool()
}

fn tone(object: &Map<String, Value>) -> Option<Tone> {
    Some(match object.get("tone")?.as_str()? {
        "success" => Tone::Success,
        "warning" => Tone::Warning,
        "danger" => Tone::Danger,
        "info" => Tone::Info,
        "muted" => Tone::Muted,
        _ => return None,
    })
}
