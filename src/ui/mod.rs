pub mod config_error_notification;
pub mod exit_confirm_dialog;
pub mod hotkey_overlay;
pub mod mru;
pub mod screen_transition;
pub mod screenshot_ui;

/// Renders a single line of text into a texture buffer, for compositor UI.
pub fn render_text(
    renderer: &mut smithay::backend::renderer::gles::GlesRenderer,
    text: &str,
    color: tethum_config::Color,
    scale: f64,
) -> anyhow::Result<crate::render_helpers::texture::TextureBuffer<smithay::backend::renderer::gles::GlesTexture>> {
    use crate::render_helpers::texture::TextureBuffer;
    use crate::utils::to_physical_precise_round;
    use pangocairo::cairo::{self, ImageSurface};
    use pangocairo::pango::FontDescription;
    use smithay::backend::allocator::Fourcc;
    use smithay::utils::Transform;

    let mut font = FontDescription::from_string("sans 12px");
    font.set_absolute_size(to_physical_precise_round(scale, font.size()));

    let surface = ImageSurface::create(cairo::Format::ARgb32, 0, 0)?;
    let cr = cairo::Context::new(&surface)?;
    let layout = pangocairo::functions::create_layout(&cr);
    layout.context().set_round_glyph_positions(false);
    layout.set_font_description(Some(&font));
    layout.set_text(text);
    let (width, height) = layout.pixel_size();

    let surface = ImageSurface::create(cairo::Format::ARgb32, width, height)?;
    let cr = cairo::Context::new(&surface)?;
    cr.set_source_rgba(
        color.r as f64,
        color.g as f64,
        color.b as f64,
        color.a as f64,
    );
    let layout = pangocairo::functions::create_layout(&cr);
    layout.context().set_round_glyph_positions(false);
    layout.set_font_description(Some(&font));
    layout.set_text(text);
    pangocairo::functions::show_layout(&cr, &layout);
    drop(cr);

    let data = surface.take_data().unwrap();
    let buffer = TextureBuffer::from_memory(
        renderer,
        &data,
        Fourcc::Argb8888,
        (width, height),
        false,
        scale,
        Transform::Normal,
        Vec::new(),
    )?;

    Ok(buffer)
}
