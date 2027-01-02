//! The Layers that an Agent writes as JSON, from the top down.

use serde::Deserialize;

use crate::language::tr;

/// How to write Layers, with an example, as `ahi-cli diagram layers` prints it for Agents.
pub const SYNTAX: &str = r#"Layers show a system from top to bottom, each layer using those below it. Write one as a
fenced block in the language `layers`, holding one JSON object:

```layers
{"layers": [
  {"label": "UI", "note": "GPUI", "items": ["Window", {"label": "Session view", "focus": true}]},
  {"label": "Server", "items": ["Registry", "Connection"]},
  {"label": "Store", "items": ["Spaces", "Sessions"]}
]}
```

- `layers`: the layers, the top one first.
- `label`: the name of a layer. `note`, optional: a few words on it.
- `items`: the names of what is in it. Write one as {"label": "..", "focus": true} to mark the part
  the reply is about.
There are no arrows or nesting: a relation that needs an arrow is a mermaid flowchart."#;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Layers {
    pub layers: Vec<Layer>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Layer {
    pub label: String,
    pub note: Option<String>,
    #[serde(default)]
    pub items: Vec<Item>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(from = "Written")]
pub struct Item {
    pub label: String,
    pub focus: bool,
}

/// An [`Item`] as written: its name alone, or an object.
#[derive(Deserialize)]
#[serde(
    untagged,
    expecting = "an item is a name or {\"label\": \"..\", \"focus\": true}"
)]
enum Written {
    Name(String),
    Object {
        label: String,
        #[serde(default)]
        focus: bool,
    },
}

impl From<Written> for Item {
    fn from(written: Written) -> Self {
        let (label, focus) = match written {
            Written::Name(label) => (label, false),
            Written::Object { label, focus } => (label, focus),
        };
        Self { label, focus }
    }
}

/// Reads the JSON of Layers, or says where it cannot and why.
pub fn parse(source: &str) -> Result<Layers, String> {
    let read: Layers = serde_json::from_str(source).map_err(|error| error.to_string())?;
    if read.layers.is_empty() {
        return Err(tr("`layers` is empty", "`layers`가 비어 있습니다").to_string());
    }
    Ok(read)
}
