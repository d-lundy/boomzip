//! How large text is: as large as the system or the settings say. What holds text grows by as much
//! as the text in it. Icons, corners and the space between things stay as they are.

use std::cell::Cell;

use gpui::{App, Pixels, px};

use super::look::{BAR, CONTROL};
use super::settings;

/// How high a line of text in `BODY` and one in `SMALL` is.
pub const LINE: f32 = 21.0;
pub const SMALL_LINE: f32 = 19.0;

/// The largest text of Windows. GNOME has even larger ones.
const MOST: f32 = 2.25;

/// What people can choose, in percent. Without a choice, it is what the system says.
#[cfg(not(target_os = "macos"))]
pub const CHOICES: [(Option<u16>, &str); 5] = [
    (None, "System"),
    (Some(100), "100%"),
    (Some(125), "125%"),
    (Some(150), "150%"),
    (Some(200), "200%"),
];
/// macOS doesn't tell apps how large it shows text.
#[cfg(target_os = "macos")]
pub const CHOICES: [(Option<u16>, &str); 4] = [
    (None, "100%"),
    (Some(125), "125%"),
    (Some(150), "150%"),
    (Some(200), "200%"),
];

thread_local! {
    /// 1 is the usual size. Everything is drawn on one thread, and each test has its own.
    static FACTOR: Cell<f32> = const { Cell::new(1.0) };
}

/// Finds out how large text is now. Each window does so before it is drawn.
pub fn follow(cx: &App) {
    let wanted = match settings::get(cx).text {
        Some(percent) => f32::from(percent) / 100.0,
        None => of_system(cx),
    };
    // Nothing is smaller than the smallest text of the design.
    FACTOR.set(match wanted.is_finite() {
        true => wanted.clamp(1.0, MOST),
        false => 1.0,
    });
}

/// GPUI knows it on Linux with Wayland. X11 has it in the scale of the whole window.
#[cfg(not(windows))]
fn of_system(cx: &App) -> f32 {
    cx.text_scale_factor()
}

/// "Text size" in the settings of Windows.
#[cfg(windows)]
#[allow(unsafe_code)]
fn of_system(_: &App) -> f32 {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows_sys::w;

    let (mut percent, mut size) = (0u32, size_of::<u32>() as u32);
    // SAFETY: both names end with zero, and `size` says how much can be written.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Accessibility"),
            w!("TextScaleFactor"),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut percent).cast(),
            &raw mut size,
        )
    };
    // Nobody has moved the slider yet if it isn't there.
    match result {
        0 => percent as f32 / 100.0,
        _ => 1.0,
    }
}

/// How much larger text is than usual, from 1 on.
pub fn factor() -> f32 {
    FACTOR.get()
}

/// The size of text that usually has this one.
pub fn sized(usual: f32) -> Pixels {
    px(usual * factor())
}

/// A height or width that usually is `usual`, of which `text` is text.
pub fn fit(usual: f32, text: f32) -> f32 {
    usual + (text * (factor() - 1.0)).round()
}

/// The height of a button, a field and the like.
pub fn control() -> f32 {
    fit(CONTROL, LINE)
}

/// The height of the bar at the top, which has room to spare.
pub fn bar() -> f32 {
    BAR.max(control() + 8.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_holds_text_grows_with_it() {
        assert_eq!((control(), bar(), fit(34.0, LINE)), (CONTROL, BAR, 34.0));
        FACTOR.set(1.5);
        assert_eq!(sized(12.0), px(18.0));
        assert_eq!((control(), bar()), (43.0, BAR));
        FACTOR.set(MOST);
        assert_eq!((control(), bar()), (58.0, 66.0));
    }
}
