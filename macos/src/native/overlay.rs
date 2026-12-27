//! Click-through panels that draw the hint badges over each display.

use super::{rect, window};
use crate::{
    config::{Config, parse_color},
    hints::{Rect, Selection, badge_positions},
};
use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{
    NSColor, NSFont, NSPanel, NSStatusWindowLevel, NSTextAlignment, NSTextField,
    NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_graphics::{CGDisplayBounds, CGError, CGGetActiveDisplayList, CGMainDisplayID};
use objc2_foundation::NSString;

pub struct Overlay {
    panels: Vec<Retained<NSPanel>>,
    fields: Vec<(usize, Retained<NSTextField>)>,
}

impl Overlay {
    pub fn show(
        mtm: MainThreadMarker,
        targets: &[Rect],
        labels: &[String],
        config: &Config,
    ) -> Self {
        let size = f64::from(config.hint_size);
        let mut output = Self {
            panels: Vec::new(),
            fields: Vec::new(),
        };
        let mut displays = [0; 32];
        let mut count = 0;
        let status = unsafe {
            CGGetActiveDisplayList(displays.len() as u32, displays.as_mut_ptr(), &mut count)
        };
        if status != CGError::Success {
            return output;
        }
        let bounds = |display| {
            let bounds = CGDisplayBounds(display);
            Rect::new(
                bounds.origin.x,
                bounds.origin.y,
                bounds.size.width,
                bounds.size.height,
            )
        };
        let screens: Vec<_> = displays[..(count as usize).min(displays.len())]
            .iter()
            .map(|&display| bounds(display))
            .collect();
        let main_height = bounds(CGMainDisplayID()).size.height;
        let mut groups = vec![Vec::new(); screens.len()];
        for (index, target) in targets.iter().enumerate() {
            if let Some((display, visible)) = screens
                .iter()
                .enumerate()
                .filter_map(|(display, &screen)| {
                    screen
                        .intersection(*target)
                        .map(|visible| (display, visible))
                })
                .max_by(|(_, a), (_, b)| a.area().total_cmp(&b.area()))
            {
                groups[display].push((index, visible));
            }
        }
        for (screen, group) in screens
            .into_iter()
            .zip(groups)
            .filter(|(_, group)| !group.is_empty())
        {
            let frame = Rect::new(
                screen.origin.x,
                main_height - screen.bottom(),
                screen.size.width,
                screen.size.height,
            );
            let panel = panel(mtm, frame);
            if config.dim_percent > 0 {
                let dim = f64::from(config.dim_percent) / 100.0;
                panel.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                    0.0, 0.0, 0.0, dim,
                )));
            }
            let Some(content) = panel.contentView() else {
                continue;
            };
            let badges = badge_positions(
                screen,
                size + 6.0,
                group.iter().map(|&(index, frame)| {
                    let width = labels[index].len() as f64 * size * 0.7 + 8.0;
                    (frame, width.max(size + 4.0))
                }),
            );
            for ((index, _), badge) in group.into_iter().zip(badges) {
                let Some(badge) = badge else { continue };
                let field = badge_field(mtm, badge.local_appkit(screen), &labels[index], config);
                content.addSubview(&field);
                output.fields.push((index, field));
            }
            panel.orderFrontRegardless();
            output.panels.push(panel);
        }
        output
    }

    pub fn show_matching(&self, selection: &Selection) {
        for (index, field) in &self.fields {
            field.setHidden(!selection.accepts(&selection.labels[*index]));
        }
    }

    pub fn len(&self) -> usize {
        self.fields.len()
    }

    pub fn shows_label(&self, index: usize) -> bool {
        self.fields.iter().any(|&(target, _)| target == index)
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        for panel in &self.panels {
            panel.orderOut(None);
            panel.close();
        }
    }
}

fn panel(mtm: MainThreadMarker, frame: Rect) -> Retained<NSPanel> {
    let panel = window(mtm, frame, NSWindowStyleMask::NonactivatingPanel);
    panel.setHidesOnDeactivate(false);
    panel.setIgnoresMouseEvents(true);
    panel.setOpaque(false);
    panel.setHasShadow(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    panel.setLevel(NSStatusWindowLevel);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    panel
}

fn color(value: &str) -> Retained<NSColor> {
    let [red, green, blue] = parse_color(value)
        .unwrap_or_default()
        .map(|part| f64::from(part) / 255.0);
    NSColor::colorWithSRGBRed_green_blue_alpha(red, green, blue, 1.0)
}

fn badge_field(
    mtm: MainThreadMarker,
    frame: Rect,
    label: &str,
    config: &Config,
) -> Retained<NSTextField> {
    let field = NSTextField::labelWithString(&NSString::from_str(label), mtm);
    field.setFrame(rect(frame));
    field.setDrawsBackground(true);
    field.setBackgroundColor(Some(&color(&config.hint_background)));
    field.setTextColor(Some(&color(&config.hint_text)));
    field.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(
        f64::from(config.hint_size),
        0.30,
    )));
    field.setAlignment(NSTextAlignment::Center);
    field
}
