//! The images of prompts on screen: small ones in the composer and the conversation, and one of the
//! conversation large over the window.

use std::io::Cursor;
use std::sync::Arc;

use ahi::language::tr;
use ahi::prompt::{ImageKind, Picture};
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::*;

/// The side of a small one.
const SMALL: Pixels = px(72.);

/// `picture` as gpui draws it, which decodes it off this thread.
pub fn shown(picture: Picture) -> Arc<Image> {
    let format = match picture.mime {
        ImageKind::Png => ImageFormat::Png,
        ImageKind::Jpeg => ImageFormat::Jpeg,
        ImageKind::Gif => ImageFormat::Gif,
        ImageKind::Webp => ImageFormat::Webp,
    };
    Arc::new(Image::from_bytes(format, picture.data))
}

/// A square that is there before the image is, so that nothing moves as it comes.
pub fn small(image: Option<Arc<Image>>, cx: &App) -> Div {
    let radius = cx.theme().radius;
    let image = image.map(|image| {
        img(image)
            .size_full()
            // Else gpui gives it the shape of the image.
            .aspect_square()
            // Its own, as a parent does not clip to its corners.
            .rounded(radius)
            // All of it, which also keeps it inside the square.
            .object_fit(ObjectFit::Contain)
    });
    div()
        .flex_none()
        .size(SMALL)
        .rounded(radius)
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().muted)
        .children(image)
}

/// Shows `image` over the window until `Esc`, a click outside or its button closes it. The focus
/// then goes back to what has it now.
pub fn show_large(image: Arc<Image>, window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, move |dialog, window, _| {
        let view = window.viewport_size();
        let close = Button::new("close-image")
            .ghost()
            .small()
            .icon(IconName::Close)
            .accessibility_label(tr("Close image", "이미지 닫기"))
            .on_click(|_, window, cx| window.close_dialog(cx));
        dialog
            .close_button(false)
            .w(view.width - px(64.))
            .margin_top(px(32.))
            .child(
                v_flex()
                    .gap_2()
                    .child(h_flex().justify_end().child(close))
                    .child(
                        img(image.clone())
                            .w_full()
                            // Less the margins, the button and the padding of the dialog.
                            .h(view.height - px(160.))
                            .object_fit(ObjectFit::ScaleDown),
                    ),
            )
    });
}

/// `data` as PNG, for a clipboard that has an image as none of the kinds that go to an Agent.
pub fn as_png(data: &[u8]) -> Option<Vec<u8>> {
    let image = image::load_from_memory(data).ok()?;
    let mut png = Vec::new();
    let into = &mut Cursor::new(&mut png);
    image.write_to(into, image::ImageFormat::Png).ok()?;
    Some(png)
}
