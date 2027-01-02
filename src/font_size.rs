//! How big the text of the window is. Independent of GPUI.

const SMALLEST: f32 = 10.;
const BIGGEST: f32 = 28.;

/// That of the UI, in whole pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FontSize(u8);

impl Default for FontSize {
    fn default() -> FontSize {
        FontSize(16)
    }
}

impl FontSize {
    pub fn new(pixels: f32) -> FontSize {
        FontSize(pixels.round().clamp(SMALLEST, BIGGEST) as u8)
    }

    pub fn bigger(self) -> FontSize {
        FontSize::new(self.pixels() + 1.)
    }

    pub fn smaller(self) -> FontSize {
        FontSize::new(self.pixels() - 1.)
    }

    pub fn pixels(self) -> f32 {
        self.0.into()
    }

    /// That of code and the terminals, 13 at the first size.
    pub fn mono_pixels(self) -> f32 {
        self.pixels() * 13. / 16.
    }
}
