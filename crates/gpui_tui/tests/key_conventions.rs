#![cfg(any(unix, windows))]

use gpui::{KeyContext, Keystroke, Modifiers, OperatingSystem};
use gpui_tui::TuiPlatform;

fn terminal_os() -> OperatingSystem {
    if cfg!(windows) {
        OperatingSystem::Windows
    } else {
        OperatingSystem::Linux
    }
}

#[test]
fn tui_platform_makes_ctrl_the_secondary_modifier() {
    let platform = TuiPlatform::new(20, 4);
    assert!(!gpui::uses_mac_key_conventions());

    let platform_info = gpui::Platform::platform_info(&*platform);
    assert!(!platform_info.is_mac());
    assert_eq!(platform_info.os, terminal_os());

    let secondary_a = Keystroke::parse_with_os("secondary-a", platform_info.os).unwrap();
    assert_eq!(secondary_a.modifiers, Modifiers::control());
}

#[test]
fn tui_platform_reports_the_terminal_keymap_os() {
    let platform = TuiPlatform::new(20, 4);
    let os = gpui::Platform::platform_info(&*platform).os;
    assert_eq!(
        KeyContext::new_with_defaults(os)
            .get("os")
            .map(|os| os.as_ref()),
        Some(if cfg!(windows) { "windows" } else { "linux" })
    );
}

#[test]
fn keyboard_layout_name_is_the_tui_keymap_context() {
    let platform = TuiPlatform::new(20, 4);
    assert_eq!(
        gpui::Platform::keyboard_layout(&*platform).name(),
        "Terminal"
    );
}
