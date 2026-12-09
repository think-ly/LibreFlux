//! The tray icon on Linux, as a StatusNotifierItem (KDE Plasma, GNOME with
//! the AppIndicator extension, waybar and most other panels)

use std::sync::OnceLock;

use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{CheckmarkItem, StandardItem, SubMenu};
use ksni::{Icon, MenuItem, ToolTip};

use super::{Act, Actions, Item, Shown, logo_argb, menu, status_line};

struct FluxTray {
    shown: Shown,
    actions: Actions,
}

fn action(act: Act) -> Box<dyn Fn(&mut FluxTray) + Send> {
    Box::new(move |t: &mut FluxTray| t.actions.perform(act))
}

fn to_ksni(items: Vec<Item>) -> Vec<MenuItem<FluxTray>> {
    items
        .into_iter()
        .map(|item| match item {
            Item::Label(label) => StandardItem {
                label,
                enabled: false,
                ..Default::default()
            }
            .into(),
            Item::Action(label, act) => StandardItem {
                label: label.into(),
                activate: action(act),
                ..Default::default()
            }
            .into(),
            Item::Check(label, checked, act) => CheckmarkItem {
                label: label.into(),
                checked,
                activate: action(act),
                ..Default::default()
            }
            .into(),
            Item::Sub(label, items) => SubMenu {
                label: label.into(),
                submenu: to_ksni(items),
                ..Default::default()
            }
            .into(),
            Item::Separator => MenuItem::Separator,
        })
        .collect()
}

impl ksni::Tray for FluxTray {
    fn id(&self) -> String {
        crate::APP_ID.into()
    }

    fn title(&self) -> String {
        "LibreFlux".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        static PIXMAPS: OnceLock<Vec<Icon>> = OnceLock::new();
        PIXMAPS
            .get_or_init(|| {
                [16, 22, 24, 32, 48, 64, 128, 256]
                    .map(|size| Icon {
                        width: size,
                        height: size,
                        data: logo_argb(size),
                    })
                    .into()
            })
            .clone()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: "LibreFlux".into(),
            description: status_line(&self.shown.target),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.actions.perform(Act::Open);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        to_ksni(menu(&self.shown))
    }
}

pub struct TrayHandle(Handle<FluxTray>);

pub fn spawn(shown: Shown, actions: Actions) -> Option<TrayHandle> {
    // Flatpak doesn't allow owning the usual StatusNotifierItem bus name; at
    // login the panel's tray host may not be up yet, so the icon registers
    // once it is
    let in_flatpak = crate::desktop::packaging() == crate::desktop::Packaging::Flatpak;
    match (FluxTray { shown, actions })
        .disable_dbus_name(in_flatpak)
        .assume_sni_available(true)
        .spawn()
    {
        Ok(h) => Some(TrayHandle(h)),
        Err(e) => {
            eprintln!("libreflux: no system tray available ({e}); running without an icon");
            None
        }
    }
}

impl TrayHandle {
    pub fn update(&self, shown: Shown) {
        self.0.update(|t| t.shown = shown);
    }

    pub fn shutdown(self) {
        self.0.shutdown().wait();
    }
}
