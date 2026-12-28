//! `--snapshot <folder>` builds every window and saves it as a picture. CI runs it to
//! check that the AppKit calls work and to show the layout, without any permission.

use super::{Controller, hotkeys, launcher_window, notice, overlay, settings, ui};
use crate::{config::Config, hints::Rect, launcher};
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBitmapImageFileType, NSBox, NSBoxType, NSColor, NSTitlePosition, NSView, NSWindowOrderingMode,
};
use objc2_foundation::{NSDictionary, NSString};
use std::path::{Path, PathBuf};

pub fn save(mtm: MainThreadMarker, controller: &Controller, folder: &Path) -> Result<(), String> {
    std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    let _status = ui::Status::new(mtm, controller);
    ui::install_edit_menu(mtm);

    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let apps = launcher::scan_apps(&launcher::application_roots(&home));
    if apps.is_empty() {
        return Err("No applications were found.".into());
    }
    println!("{} applications found", apps.len());
    let items = launcher::results("sa", &apps, &[home.join("Documents/Sales report.pdf")], &[]);
    let icons: Vec<_> = items.iter().map(launcher_window::icon_for).collect();
    let mut window = launcher_window::LauncherWindow::new(mtm, controller);
    window.open(mtm);
    window.show(mtm, &items, 0, &icons);
    let content = window.panel.contentView().ok_or("No launcher view.")?;
    window.field.setStringValue(&NSString::from_str("sa"));
    write(mtm, &content, &folder.join("launcher.png"))?;
    window.close();

    let settings = settings::Settings::new(mtm, controller, &Config::default(), "Information");
    let content = settings.window.contentView().ok_or("No settings view.")?;
    for page in 0..settings.tabs.numberOfTabViewItems() {
        settings.tabs.selectTabViewItemAtIndex(page);
        write(mtm, &content, &folder.join(format!("settings-{page}.png")))?;
    }
    // Nothing has activated the app here, which is when a panel would stay hidden.
    settings.present();
    if !settings.window.isVisible() || settings.window.hidesOnDeactivate() {
        return Err("The settings window does not appear.".into());
    }
    settings.window.orderOut(None);

    // Badges are only checked for construction; they need another app's window.
    let targets = [Rect::new(100.0, 100.0, 80.0, 24.0)];
    let overlay = overlay::Overlay::show(mtm, &targets, &["A".to_owned()], &Config::default());
    println!("{} hint badge shown", overlay.len());
    drop(notice::Notice::show(mtm, "Notice"));

    if !hotkeys::install_handler() {
        return Err("The hotkey handler could not be installed.".into());
    }
    let keys = hotkeys::HotKeys::register(&Config::default());
    if !keys.refused.is_empty() {
        return Err(format!("Could not register {}.", keys.refused.join(", ")));
    }
    println!("global shortcuts registered");

    // The mail index uses the system SQLite; make sure it links and runs.
    let db = indexer_core::sqlite::Database::connect(Path::new(":memory:"), true)?;
    db.execute(indexer_core::gmail::SCHEMA)?;
    indexer_core::gmail::search(&db, "nobody", "envío", 1)?;
    db.execute(indexer_core::microsoft::SCHEMA)?;
    indexer_core::microsoft::search(&db, "nobody", "envío", 1)?;
    println!("mail index works");
    // Chat indexes are separate files, with their own `message` table.
    let db = indexer_core::sqlite::Database::connect(Path::new(":memory:"), true)?;
    db.execute(indexer_core::chat::SCHEMA)?;
    indexer_core::chat::initialize(&db)?;
    indexer_core::chat::search(&db, "envío", 1)?;
    println!("message index works");
    Ok(())
}

fn write(mtm: MainThreadMarker, view: &NSView, path: &Path) -> Result<(), String> {
    // The blur behind the window is not drawn offscreen, so paint a plain backdrop.
    let bounds = view.bounds();
    let backdrop = NSBox::initWithFrame(NSBox::alloc(mtm), bounds);
    backdrop.setBoxType(NSBoxType::Custom);
    backdrop.setTitlePosition(NSTitlePosition::NoTitle);
    backdrop.setBorderWidth(0.0);
    backdrop.setFillColor(&NSColor::windowBackgroundColor());
    view.addSubview_positioned_relativeTo(&backdrop, NSWindowOrderingMode::Below, None);
    let bitmap = view
        .bitmapImageRepForCachingDisplayInRect(bounds)
        .ok_or("Could not create a bitmap.")?;
    view.cacheDisplayInRect_toBitmapImageRep(bounds, &bitmap);
    backdrop.removeFromSuperview();
    let data = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }
    .ok_or("Could not encode the picture.")?;
    std::fs::write(path, data.to_vec()).map_err(|error| error.to_string())?;
    Ok(())
}
