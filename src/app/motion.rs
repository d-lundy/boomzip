//! Short movements that show where something comes from. None of them runs while nothing happens,
//! and GPUI skips them all when the system asks for less motion.

use std::time::Duration;

use boomdesign::{FADE, GROW, RISE, SLIDE};
use gpui::{Animation, AnimationExt, App, ElementId, Styled, ease_out_quint, prelude::*, px};

fn quick(time: Duration) -> Animation {
    Animation::new(time).with_easing(ease_out_quint())
}

/// Fades in while moving to its place from `down` below it, or above if negative.
pub fn rise<E: Styled + IntoElement + 'static>(
    element: E,
    id: impl Into<ElementId>,
    down: f32,
) -> impl IntoElement {
    element
        .relative()
        .with_animation(id, quick(RISE), move |element, t| {
            element.opacity(t).top(px(down * (1.0 - t)))
        })
}

/// Comes in from `side`, for going into a folder and back.
pub fn slide<E: Styled + IntoElement + 'static>(
    element: E,
    id: impl Into<ElementId>,
    side: f32,
) -> impl IntoElement {
    element
        .relative()
        .with_animation(id, quick(SLIDE), move |element, t| {
            element.opacity(0.2 + 0.8 * t).left(px(side * (1.0 - t)))
        })
}

/// Only fades in.
pub fn fade<E: Styled + IntoElement + 'static>(
    element: E,
    id: impl Into<ElementId>,
) -> impl IntoElement {
    element.with_animation(id, quick(FADE), |element, t| element.opacity(t))
}

/// Grows to its full width.
pub fn grow<E: Styled + IntoElement + 'static>(
    element: E,
    id: impl Into<ElementId>,
) -> impl IntoElement {
    element.with_animation(id, quick(GROW), |element, t| element.w(gpui::relative(t)))
}

/// Does what the system says about motion.
pub fn follow_system(cx: &mut App) {
    #[cfg(target_os = "macos")]
    {
        use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
        // SAFETY: a class method without arguments that returns the one workspace, and a getter
        // that returns a BOOL.
        let less = unsafe {
            let workspace: Option<Retained<AnyObject>> =
                msg_send![class!(NSWorkspace), sharedWorkspace];
            workspace.is_some_and(|w| msg_send![&*w, accessibilityDisplayShouldReduceMotion])
        };
        cx.set_reduce_motion(less);
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
        };
        let mut moves: i32 = 1;
        // SAFETY: this setting is written as one BOOL, and `moves` is one.
        let known = unsafe {
            SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut moves).cast(), 0)
        };
        cx.set_reduce_motion(known != 0 && moves == 0);
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        // GNOME and what follows it. Without the program or the setting, things move.
        let asked = cx.background_spawn(async {
            std::process::Command::new("gsettings")
                .args(["get", "org.gnome.desktop.interface", "enable-animations"])
                .output()
                .is_ok_and(|said| said.stdout.starts_with(b"false"))
        });
        cx.spawn(async move |cx| {
            let less = asked.await;
            cx.update(|cx| cx.set_reduce_motion(less));
        })
        .detach();
    }
}
