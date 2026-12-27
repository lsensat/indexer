//! A small message near the bottom of the screen, so that nothing fails silently.

use super::{rect, window};
use crate::hints::Rect;
use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{
    NSColor, NSFont, NSPanel, NSScreen, NSStatusWindowLevel, NSTextAlignment, NSTextField,
    NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_foundation::NSString;

const WIDTH: f64 = 560.0;

pub struct Notice(Retained<NSPanel>);

impl Notice {
    pub fn show(mtm: MainThreadMarker, message: &str) -> Self {
        let lines = message.lines().count().max(1) as f64;
        let height = 18.0 * lines + 24.0;
        let origin = NSScreen::mainScreen(mtm).map_or((0.0, 0.0), |screen| {
            let visible = screen.visibleFrame();
            (
                visible.origin.x + (visible.size.width - WIDTH) / 2.0,
                visible.origin.y + 60.0,
            )
        });
        let panel = window(
            mtm,
            Rect::new(origin.0, origin.1, WIDTH, height),
            NSWindowStyleMask::NonactivatingPanel,
        );
        panel.setHidesOnDeactivate(false);
        panel.setIgnoresMouseEvents(true);
        panel.setLevel(NSStatusWindowLevel);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        panel.setBackgroundColor(Some(&NSColor::windowBackgroundColor()));
        let label = NSTextField::wrappingLabelWithString(&NSString::from_str(message), mtm);
        label.setFrame(rect(Rect::new(12.0, 12.0, WIDTH - 24.0, height - 24.0)));
        label.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        label.setAlignment(NSTextAlignment::Center);
        if let Some(content) = panel.contentView() {
            content.addSubview(&label);
        }
        panel.orderFrontRegardless();
        Self(panel)
    }
}

impl Drop for Notice {
    fn drop(&mut self) {
        self.0.orderOut(None);
    }
}
