//! The Help tab's "Support Wildo's World" panel: the Wildo's World image and a PayPal
//! donation link.

use nih_plug_egui::egui::{self, Color32, ColorImage, RichText, TextureHandle, TextureOptions};

pub const PAYPAL_URL: &str = "https://www.paypal.com/qrcodes/p2pqrc/K5AKVLJ6QAYEN";

/// 192 × 192 RGBA pixels of the Wildo's World image.
const SIDE: usize = 192;
static RGBA: &[u8] = include_bytes!("../assets/wildos-world-192.rgba");

pub fn open(url: &str) {
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

/// `side` is the image's size in points; `guide` is a link to the app's documentation.
pub fn panel(
    ui: &mut egui::Ui,
    tex: &mut Option<TextureHandle>,
    app: &str,
    accent: Color32,
    side: f32,
    guide: (&str, &str),
) {
    let tex = tex.get_or_insert_with(|| {
        let img = ColorImage::from_rgba_unmultiplied([SIDE, SIDE], RGBA);
        ui.ctx().load_texture("wildos-world", img, TextureOptions::LINEAR)
    });
    ui.horizontal(|ui| {
        ui.add(egui::Image::new((tex.id(), egui::vec2(side, side))));
        ui.add_space(12.0);
        ui.vertical(|ui| {
            ui.label(RichText::new("Wildo's World").size(18.0).strong().color(accent));
            ui.add_space(2.0);
            ui.label(format!(
                "{app} is free and open source. If you enjoy it, you can support its \
                 development with a donation through PayPal."
            ));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button(RichText::new("Donate with PayPal").strong()).clicked() {
                    open(PAYPAL_URL);
                }
                ui.add_space(12.0);
                if ui.link(guide.0).clicked() {
                    open(guide.1);
                }
            });
        });
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn image_is_the_right_size() {
        assert_eq!(super::RGBA.len(), super::SIDE * super::SIDE * 4);
    }
}
