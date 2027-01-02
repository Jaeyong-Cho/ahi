//! What a prompt is: its text and its images. Independent of GPUI.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::language::tr;

/// The most bytes of one image.
pub const MOST_BYTES: usize = 5 * 1024 * 1024;

/// The most images of one prompt.
pub const MOST_IMAGES: usize = 10;

/// The kinds that go to an Agent as images.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageKind {
    #[serde(rename = "image/png")]
    Png,
    #[serde(rename = "image/jpeg")]
    Jpeg,
    #[serde(rename = "image/gif")]
    Gif,
    #[serde(rename = "image/webp")]
    Webp,
}

impl ImageKind {
    /// The one that the bytes are, told by how they start.
    pub fn of(bytes: &[u8]) -> Option<Self> {
        match bytes {
            [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => Some(Self::Png),
            [0xff, 0xd8, 0xff, ..] => Some(Self::Jpeg),
            [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some(Self::Gif),
            [
                b'R',
                b'I',
                b'F',
                b'F',
                _,
                _,
                _,
                _,
                b'W',
                b'E',
                b'B',
                b'P',
                ..,
            ] => Some(Self::Webp),
            _ => None,
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
        }
    }

    pub(crate) fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Gif => "gif",
            Self::Webp => "webp",
        }
    }
}

/// Why an image is not attached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The Agent did not say that it takes images.
    AgentTakesNone,
    NotAnImage,
    TooLarge,
    TooMany,
}

impl Refusal {
    pub fn reason(self) -> &'static str {
        match self {
            Self::AgentTakesNone => tr(
                "This Agent does not take images.",
                "이 Agent는 이미지를 받지 않습니다.",
            ),
            Self::NotAnImage => tr(
                "Only PNG, JPEG, GIF and WebP images can be attached.",
                "PNG, JPEG, GIF, WebP 이미지만 첨부할 수 있습니다.",
            ),
            Self::TooLarge => tr(
                "An image can be at most 5 MB.",
                "이미지는 한 장에 5MB까지 첨부할 수 있습니다.",
            ),
            Self::TooMany => tr(
                "A prompt can have at most 10 images.",
                "프롬프트 하나에 이미지는 10장까지 첨부할 수 있습니다.",
            ),
        }
    }
}

/// The kind of the image of `bytes`, unless a prompt that has `attached` images cannot take it.
pub fn accept(bytes: &[u8], attached: usize) -> Result<ImageKind, Refusal> {
    let kind = ImageKind::of(bytes).ok_or(Refusal::NotAnImage)?;
    if bytes.len() > MOST_BYTES {
        Err(Refusal::TooLarge)
    } else if attached >= MOST_IMAGES {
        Err(Refusal::TooMany)
    } else {
        Ok(kind)
    }
}

/// An image of a [`Prompt`]: a file beside the transcript of its Session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Image {
    pub file: String,
    pub mime: ImageKind,
}

/// A prompt as the Server keeps it: in a queue, a conversation and a record. Without an image it
/// is written as the plain string that a prompt was before there were images.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Written", into = "Written")]
pub struct Prompt {
    pub text: String,
    pub images: Vec<Image>,
}

impl Prompt {
    /// Adds what `part` has to this one, with `between` between their texts.
    pub(crate) fn join(&mut self, part: Prompt, between: &str) {
        if !part.text.is_empty() {
            if !self.text.is_empty() {
                self.text.push_str(between);
            }
            self.text.push_str(&part.text);
        }
        self.images.extend(part.images);
    }

    /// The one line that names it. `None` when there is nothing in it.
    pub fn headline(&self) -> Option<&str> {
        let line = self.text.trim().lines().next().map(str::trim_end);
        line.or_else(|| (!self.images.is_empty()).then(|| tr("Image", "이미지")))
    }
}

impl From<&str> for Prompt {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl From<String> for Prompt {
    fn from(text: String) -> Self {
        Self {
            text,
            images: Vec::new(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Written {
    Text(String),
    WithImages { text: String, images: Vec<Image> },
}

impl From<Written> for Prompt {
    fn from(written: Written) -> Self {
        match written {
            Written::Text(text) => text.into(),
            Written::WithImages { text, images } => Self { text, images },
        }
    }
}

impl From<Prompt> for Written {
    fn from(Prompt { text, images }: Prompt) -> Self {
        if images.is_empty() {
            Self::Text(text)
        } else {
            Self::WithImages { text, images }
        }
    }
}

/// A prompt as a window has it, and as it goes to an Agent: with the bytes of its images.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Composed {
    pub text: String,
    pub images: Vec<Picture>,
}

impl From<&str> for Composed {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl From<String> for Composed {
    fn from(text: String) -> Self {
        Self {
            text,
            images: Vec::new(),
        }
    }
}

/// The bytes of an image, in base64 on the wire.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picture {
    pub mime: ImageKind,
    #[serde(with = "in_base64")]
    pub data: Vec<u8>,
}

impl fmt::Debug for Picture {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{} of {} bytes", self.mime.mime(), self.data.len())
    }
}

mod in_base64 {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer, de::Error as _};

    pub fn serialize<S: Serializer>(data: &[u8], to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&STANDARD.encode(data))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(from)?;
        STANDARD.decode(text).map_err(D::Error::custom)
    }
}
