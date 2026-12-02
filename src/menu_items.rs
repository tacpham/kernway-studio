//! The rows of kernway's menus (menu bar, right-click, navigator, module
//! menus), shared by the core and every module so all menus line up in one
//! text column, as in IntelliJ: a row with an icon puts it in the icon
//! column, a row without one leaves that column empty.

use crate::chrome::{self, Icon};
use eframe::egui;

/// A frameless menu item with a chrome icon; true when clicked.
pub(crate) fn chrome_menu_item(ui: &mut egui::Ui, icon: Icon, text: &str) -> bool {
    chrome_menu_item_enabled(ui, icon, text, true)
}

/// A menu item with no icon: its text in the icon items' text column (as in IntelliJ).
pub(crate) fn text_item(ui: &mut egui::Ui, text: &str, enabled: bool) -> bool {
    text_row(ui, text, enabled).clicked()
}

/// [`text_item`]'s response (for a tooltip).
pub(crate) fn text_row(ui: &mut egui::Ui, text: &str, enabled: bool) -> egui::Response {
    let r = ui.add_enabled(enabled, egui::Button::new(format!("      {text}")).frame(false));
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, text));
    r
}

pub(crate) fn chrome_menu_item_enabled(ui: &mut egui::Ui, icon: Icon, text: &str, enabled: bool) -> bool {
    let r = ui.add_enabled(enabled, egui::Button::new(format!("      {text}")).frame(false));
    let c = ui.visuals().text_color();
    chrome::paint(ui.painter(), egui::Rect::from_min_size(r.rect.min + egui::vec2(2.0, (r.rect.height() - 14.0) / 2.0), egui::vec2(14.0, 14.0)), icon, if enabled { c } else { c.gamma_multiply(0.4) });
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, text));
    r.clicked()
}
