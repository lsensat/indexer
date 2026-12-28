//! The launcher: a search field over a short list of results.

use super::{Controller, rect};
use crate::{
    hints::Rect,
    launcher::{Item, Kind, MAX_RESULTS, TIPS},
};
use objc2::{
    MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, rc::Retained,
    runtime::ProtocolObject, sel,
};
use objc2_app_kit::{
    NSBackingStoreType, NSBox, NSBoxType, NSButton, NSColor, NSFocusRingType, NSFont, NSImage,
    NSImageView, NSLineBreakMode, NSPanel, NSScreen, NSStatusWindowLevel, NSTextField,
    NSTitlePosition, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectState, NSVisualEffectView, NSWindowButton, NSWindowCollectionBehavior,
    NSWindowStyleMask, NSWindowTitleVisibility, NSWorkspace,
};
use objc2_foundation::{NSRect, NSString};

const WIDTH: f64 = 640.0;
const HEADER: f64 = 60.0;
const ROW: f64 = 46.0;
const PADDING: f64 = 8.0;
const FOOTER: f64 = 28.0;

define_class!(
    // A panel without a title bar button set only takes typing if it says so.
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    pub struct KeyPanel;

    impl KeyPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool {
            true
        }
    }
);

impl KeyPanel {
    fn new(mtm: MainThreadMarker, frame: NSRect, style: NSWindowStyleMask) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        unsafe {
            msg_send![super(this), initWithContentRect: frame, styleMask: style,
                backing: NSBackingStoreType::Buffered, defer: false]
        }
    }
}

pub struct LauncherWindow {
    controller: Retained<Controller>,
    pub panel: Retained<KeyPanel>,
    pub field: Retained<NSTextField>,
    background: Retained<NSVisualEffectView>,
    rows: Vec<Retained<NSView>>,
}

impl LauncherWindow {
    pub fn new(mtm: MainThreadMarker, controller: &Controller) -> Self {
        let frame = rect(Rect::new(0.0, 0.0, WIDTH, HEADER));
        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::FullSizeContentView
            | NSWindowStyleMask::NonactivatingPanel;
        let panel = KeyPanel::new(mtm, frame, style);
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setTitle(&NSString::from_str("Indexer Launcher"));
        panel.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        panel.setTitlebarAppearsTransparent(true);
        for button in [
            NSWindowButton::CloseButton,
            NSWindowButton::MiniaturizeButton,
            NSWindowButton::ZoomButton,
        ] {
            if let Some(button) = panel.standardWindowButton(button) {
                button.setHidden(true);
            }
        }
        panel.setLevel(NSStatusWindowLevel);
        panel.setHidesOnDeactivate(false);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        panel.setDelegate(Some(ProtocolObject::from_ref(controller)));

        let background = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), frame);
        background.setMaterial(NSVisualEffectMaterial::Popover);
        background.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        background.setState(NSVisualEffectState::Active);
        panel.setContentView(Some(&background));

        let field = NSTextField::textFieldWithString(&NSString::from_str(""), mtm);
        field.setPlaceholderString(Some(&NSString::from_str(
            "Search apps, files, @m mail or calculate",
        )));
        field.setFont(Some(&NSFont::systemFontOfSize(22.0)));
        field.setBordered(false);
        field.setBezeled(false);
        field.setDrawsBackground(false);
        field.setFocusRingType(NSFocusRingType::None);
        field.setUsesSingleLineMode(true);
        unsafe { field.setDelegate(Some(ProtocolObject::from_ref(controller))) };
        background.addSubview(&field);

        let mut window = Self {
            controller: controller.retain(),
            panel,
            field,
            background,
            rows: Vec::new(),
        };
        window.layout(HEADER);
        window
    }

    /// Opens on the display with the keyboard focus, in its upper third.
    pub fn open(&mut self, mtm: MainThreadMarker) {
        self.field.setStringValue(&NSString::from_str(""));
        self.show(mtm, &[], 0, &[]);
        if let Some(screen) = NSScreen::mainScreen(mtm) {
            let visible = screen.visibleFrame();
            let top = visible.origin.y + visible.size.height * 0.80;
            let height = self.panel.frame().size.height;
            self.panel.setFrame_display(
                rect(Rect::new(
                    visible.origin.x + (visible.size.width - WIDTH) / 2.0,
                    top - height,
                    WIDTH,
                    height,
                )),
                true,
            );
        }
        self.panel.makeKeyAndOrderFront(None);
        self.panel.makeFirstResponder(Some(&self.field));
    }

    pub fn close(&self) {
        self.panel.orderOut(None);
    }

    pub fn is_open(&self) -> bool {
        self.panel.isVisible()
    }

    pub fn query(&self) -> String {
        self.field.stringValue().to_string()
    }

    fn layout(&mut self, height: f64) {
        let mut frame = self.panel.frame();
        frame.origin.y += frame.size.height - height;
        frame.size.width = WIDTH;
        frame.size.height = height;
        self.panel.setFrame_display(frame, true);
        self.field.setFrame(rect(Rect::new(
            20.0,
            height - HEADER + 15.0,
            WIDTH - 40.0,
            30.0,
        )));
    }

    /// `icons` holds one entry per item; `None` draws the calculator symbol.
    pub fn show(
        &mut self,
        mtm: MainThreadMarker,
        items: &[Item],
        selected: usize,
        icons: &[Option<Retained<NSImage>>],
    ) {
        for row in self.rows.drain(..) {
            row.removeFromSuperview();
        }
        let count = items.len().min(MAX_RESULTS);
        let footer = if self.query().trim().is_empty() {
            FOOTER
        } else {
            0.0
        };
        let height = if count == 0 {
            HEADER + footer
        } else {
            HEADER + count as f64 * ROW + PADDING + footer
        };
        self.layout(height);
        if footer > 0.0 {
            let frame = Rect::new(20.0, 7.0, WIDTH - 40.0, 16.0);
            let tips = label(mtm, TIPS, frame, 11.0);
            tips.setTextColor(Some(&NSColor::secondaryLabelColor()));
            self.background.addSubview(&tips);
            self.rows.push(tips.into_super().into_super());
        }
        for (index, item) in items.iter().take(count).enumerate() {
            let y = height - HEADER - (index as f64 + 1.0) * ROW;
            let icon = icons.get(index).and_then(Option::as_deref);
            let row = row(mtm, item, index == selected, icon);
            make_clickable(mtm, &row, index, &self.controller);
            row.setFrameOrigin(rect(Rect::new(PADDING, y, 0.0, 0.0)).origin);
            self.background.addSubview(&row);
            self.rows.push(row);
        }
    }
}

pub fn icon_for(item: &Item) -> Option<Retained<NSImage>> {
    match item.kind {
        Kind::Answer => NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("equal.circle"),
            None,
        ),
        Kind::Mail => NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("envelope"),
            None,
        ),
        Kind::Chat => NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("bubble.left"),
            None,
        ),
        Kind::App | Kind::File => {
            Some(NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(&item.target)))
        }
    }
}

fn label(mtm: MainThreadMarker, text: &str, frame: Rect, size: f64) -> Retained<NSTextField> {
    let label = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    label.setFrame(rect(frame));
    label.setFont(Some(&NSFont::systemFontOfSize(size)));
    label.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    label
}

fn row(
    mtm: MainThreadMarker,
    item: &Item,
    selected: bool,
    icon: Option<&NSImage>,
) -> Retained<NSView> {
    let width = WIDTH - 2.0 * PADDING;
    let frame = rect(Rect::new(0.0, 0.0, width, ROW));
    let view = NSView::initWithFrame(NSView::alloc(mtm), frame);
    if selected {
        let highlight = NSBox::initWithFrame(NSBox::alloc(mtm), frame);
        highlight.setBoxType(NSBoxType::Custom);
        highlight.setTitlePosition(NSTitlePosition::NoTitle);
        highlight.setBorderWidth(0.0);
        highlight.setCornerRadius(8.0);
        highlight.setFillColor(&NSColor::selectedContentBackgroundColor());
        view.addSubview(&highlight);
    }
    if let Some(icon) = icon {
        let image = NSImageView::imageViewWithImage(icon, mtm);
        image.setFrame(rect(Rect::new(10.0, 8.0, 30.0, 30.0)));
        view.addSubview(&image);
    }
    let text_width = width - 62.0;
    let title = label(
        mtm,
        &item.title,
        Rect::new(50.0, 22.0, text_width, 19.0),
        14.0,
    );
    let subtitle = label(
        mtm,
        &item.subtitle,
        Rect::new(50.0, 6.0, text_width, 15.0),
        11.0,
    );
    if selected {
        let white = NSColor::alternateSelectedControlTextColor();
        title.setTextColor(Some(&white));
        subtitle.setTextColor(Some(&white));
    } else {
        subtitle.setTextColor(Some(&NSColor::secondaryLabelColor()));
    }
    view.addSubview(&title);
    view.addSubview(&subtitle);

    view
}

/// Lays an invisible button over a row.
fn make_clickable(mtm: MainThreadMarker, row: &NSView, index: usize, controller: &Controller) {
    let button = NSButton::initWithFrame(NSButton::alloc(mtm), row.bounds());
    button.setTransparent(true);
    button.setTag(index as isize);
    button.setRefusesFirstResponder(true);
    unsafe {
        button.setTarget(Some(controller));
        button.setAction(Some(sel!(pickRow:)));
    }
    row.addSubview(&button);
}
