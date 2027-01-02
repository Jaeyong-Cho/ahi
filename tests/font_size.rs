//! How big the text of the window is.

use ahi::font_size::FontSize;

#[test]
fn a_size_is_whole_pixels_from_10_to_28() {
    assert_eq!(FontSize::default().pixels(), 16.);
    assert_eq!(FontSize::new(17.6).pixels(), 18.);
    assert_eq!(FontSize::new(-1.).pixels(), 10.);
    assert_eq!(FontSize::new(99.).pixels(), 28.);
}

#[test]
fn a_step_is_one_pixel_within_the_limits() {
    let first = FontSize::default();
    assert_eq!(first.bigger().pixels(), 17.);
    assert_eq!(first.smaller().pixels(), 15.);
    assert_eq!(FontSize::new(28.).bigger(), FontSize::new(28.));
    assert_eq!(FontSize::new(10.).smaller(), FontSize::new(10.));
}

#[test]
fn the_monospace_text_keeps_its_share_of_the_size() {
    assert_eq!(FontSize::default().mono_pixels(), 13.);
    assert_eq!(FontSize::new(24.).mono_pixels(), 19.5);
}
