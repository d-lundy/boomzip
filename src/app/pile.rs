//! What the start screen and the progress look like: files that are packed into a box.

use gpui::{
    AnimationExt, AnimationPhase, Role, SharedString, SpringAnimation, SpringConfig, div,
    prelude::*, px, relative,
};

use super::look::{Colors, icon};

/// The box, with files that are half behind it. They spread out while others are held over the
/// window.
pub fn pile(is_held: bool, colors: Colors) -> impl IntoElement {
    // From the outside in, so that the inner ones lie on top. The side, the step, how far from the
    // middle when packed and when out, and the picture.
    const FILES: [(f32, f32, f32, f32, &str); 6] = [
        (-1.0, 3.0, 116.0, 170.0, "music"),
        (1.0, 3.0, 116.0, 170.0, "code"),
        (-1.0, 2.0, 84.0, 124.0, "film"),
        (1.0, 2.0, 84.0, 124.0, "text"),
        (-1.0, 1.0, 48.0, 72.0, "image"),
        (1.0, 1.0, 48.0, 72.0, "table"),
    ];
    let spring = SpringAnimation::new(SpringConfig::new(210.0, 21.0, 1.0))
        .with_epsilon(0.002)
        .to(AnimationPhase::from(is_held))
        // They are packed when the window appears.
        .from(AnimationPhase::from(1.0));
    div()
        .relative()
        .w(px(400.0))
        .h(px(96.0))
        .flex_none()
        .mb(px(8.0))
        .with_spring("pile", spring, move |pile, spread| {
            let spread = spread.interpolate(0.0, 1.0);
            let card = |x: f32, y: f32, size: f32| {
                div()
                    .absolute()
                    .left(px(200.0 + x - size / 2.0))
                    .top(px(48.0 + y - size / 2.0))
                    .size(px(size))
                    .rounded(px(size * 0.27))
                    .flex()
                    .items_center()
                    .justify_center()
            };
            let files = FILES.into_iter().map(|(side, step, packed, out, name)| {
                let size = 54.0 - 6.0 * step;
                let x = side * (packed + (out - packed) * spread);
                // The outer ones hang lower.
                let y = step * step * (1.0 + 1.2 * spread);
                card(x, y, size)
                    .bg(colors.raised)
                    .border_1()
                    .border_color(colors.line)
                    .shadow_sm()
                    .child(icon(name, size * 0.5, colors.paint(name)))
            });
            pile.children(files).child(
                card(0.0, 0.0, 68.0 + 8.0 * spread)
                    .bg(colors.brand(180.0))
                    .shadow_lg()
                    .child(icon("archive", 36.0 + 4.0 * spread, colors.on_accent)),
            )
        })
}

/// How far some work is. Without a `fraction`, a short piece goes back and forth to `swing`.
pub fn progress(
    id: (&'static str, u64),
    label: SharedString,
    fraction: Option<f32>,
    swing: f32,
    colors: Colors,
) -> impl IntoElement {
    let (start, length) = match fraction {
        Some(fraction) => (0.0, fraction.clamp(0.0, 1.0)),
        None => (0.75 * swing.clamp(0.0, 1.0), 0.25),
    };
    div()
        .id(id)
        .role(Role::ProgressIndicator)
        .aria_label(label)
        .aria_min_numeric_value(0.0)
        .aria_max_numeric_value(100.0)
        .when_some(fraction, |bar, fraction| {
            bar.aria_numeric_value((fraction * 100.0).floor().into())
        })
        .relative()
        .h(px(6.0))
        .w_full()
        .rounded_full()
        .bg(colors.control)
        .child(
            div()
                .absolute()
                .left(relative(start))
                .h_full()
                .w(relative(length))
                .rounded_full()
                .bg(colors.brand(270.0)),
        )
}
