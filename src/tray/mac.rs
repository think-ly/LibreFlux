//! The menu bar icon on macOS: click it for the menu
//!
//! AppKit only works on the main thread, so there the main thread runs the
//! app and the colour loop gets a thread of its own; the two meet in
//! `SHARED`, which the main thread checks on a timer

use std::cell::RefCell;
use std::io;
use std::sync::Mutex;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{AllocAnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBitmapImageRep, NSControlStateValueOn,
    NSDeviceRGBColorSpace, NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem,
    NSVariableStatusItemLength,
};
use objc2_foundation::{NSSize, NSString, NSTimer};

use super::{Act, Actions, Item, Shown, logo_argb, menu, status_line};

/// How often the main thread looks for changes
const CHECK_EVERY: f64 = 0.15;

struct Shared {
    shown: Shown,
    actions: Actions,
    changed: bool,
}

static SHARED: Mutex<Option<Shared>> = Mutex::new(None);

/// The main thread's side
struct Bar {
    item: Retained<NSStatusItem>,
    /// What each menu item does, by its tag
    acts: Vec<Act>,
}

thread_local! {
    static BAR: RefCell<Option<Bar>> = const { RefCell::new(None) };
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and this doesn't
    // implement Drop
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LibreFluxMenuBar"]
    struct Target;

    impl Target {
        #[unsafe(method(check:))]
        fn check(&self, _timer: &NSTimer) {
            refresh(self);
        }

        #[unsafe(method(choose:))]
        fn choose(&self, item: &NSMenuItem) {
            let act = BAR.with_borrow(|bar| bar.as_ref()?.acts.get(item.tag() as usize).copied());
            let actions = SHARED.lock().unwrap().as_ref().map(|s| s.actions.clone());
            if let (Some(act), Some(actions)) = (act, actions) {
                actions.perform(act);
            }
        }
    }
);

impl Target {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSObject's plain initialiser
        unsafe { msg_send![super(this), init] }
    }
}

pub struct TrayHandle;

pub fn spawn(shown: Shown, actions: Actions) -> Option<TrayHandle> {
    *SHARED.lock().unwrap() = Some(Shared {
        shown,
        actions,
        changed: true,
    });
    Some(TrayHandle)
}

impl TrayHandle {
    pub fn update(&self, shown: Shown) {
        if let Some(s) = SHARED.lock().unwrap().as_mut() {
            s.shown = shown;
            s.changed = true;
        }
    }

    /// The process exits straight after, which takes the icon away
    pub fn shutdown(self) {}
}

/// Run `serve` (the colour loop) on its own thread while this one runs the
/// app; exits the process when `serve` finishes
pub fn run_app(serve: impl FnOnce() -> io::Result<()> + Send + 'static) -> io::Result<()> {
    let Some(mtm) = MainThreadMarker::new() else {
        return serve();
    };
    std::thread::spawn(move || {
        let code = match serve() {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("libreflux: {e}");
                1
            }
        };
        std::process::exit(code);
    });
    let app = NSApplication::sharedApplication(mtm);
    // In the menu bar only, not the Dock
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let target = Target::new(mtm);
    // SAFETY: `check:` takes the timer, as the selector expects
    unsafe {
        NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
            CHECK_EVERY,
            &target,
            sel!(check:),
            None,
            true,
        );
    }
    app.run();
    Ok(())
}

/// Show what the colour loop last sent, if it changed
fn refresh(target: &Target) {
    let mtm = target.mtm();
    let shown = {
        let mut shared = SHARED.lock().unwrap();
        match shared.as_mut() {
            Some(s) if s.changed => {
                s.changed = false;
                s.shown
            }
            _ => return,
        }
    };
    BAR.with_borrow_mut(|bar| {
        let bar = bar.get_or_insert_with(|| {
            let item =
                NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
            if let (Some(button), Some(image)) = (item.button(mtm), icon()) {
                button.setImage(Some(&image));
            }
            Bar {
                item,
                acts: Vec::new(),
            }
        });
        if let Some(button) = bar.item.button(mtm) {
            let tip = format!("LibreFlux - {}", status_line(&shown.target));
            button.setToolTip(Some(&NSString::from_str(&tip)));
        }
        bar.acts.clear();
        let menu = build_menu(menu(&shown), target, &mut bar.acts, mtm);
        bar.item.setMenu(Some(&menu));
    });
}

fn menu_item(
    title: &str,
    act: Option<Act>,
    target: &Target,
    acts: &mut Vec<Act>,
) -> Retained<NSMenuItem> {
    let mtm = target.mtm();
    let action = act.map(|_| sel!(choose:));
    // SAFETY: `choose:` takes the menu item, as menu actions do
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            action,
            &NSString::from_str(""),
        )
    };
    match act {
        Some(act) => {
            acts.push(act);
            item.setTag(acts.len() as isize - 1);
            let target: &AnyObject = target;
            // SAFETY: the target lives as long as the app (the timer keeps it)
            unsafe { item.setTarget(Some(target)) };
        }
        None => item.setEnabled(false),
    }
    item
}

fn build_menu(
    items: Vec<Item>,
    target: &Target,
    acts: &mut Vec<Act>,
    mtm: MainThreadMarker,
) -> Retained<NSMenu> {
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    for item in items {
        let entry = match item {
            Item::Label(text) => menu_item(&text, None, target, acts),
            Item::Action(text, act) => menu_item(text, Some(act), target, acts),
            Item::Check(text, checked, act) => {
                let entry = menu_item(text, Some(act), target, acts);
                if checked {
                    entry.setState(NSControlStateValueOn);
                }
                entry
            }
            Item::Sub(text, items) => {
                let entry = menu_item(text, None, target, acts);
                entry.setEnabled(true);
                entry.setSubmenu(Some(&build_menu(items, target, acts, mtm)));
                entry
            }
            Item::Separator => NSMenuItem::separatorItem(mtm),
        };
        menu.addItem(&entry);
    }
    menu
}

/// The logo, sized for the menu bar (twice over, for Retina screens)
fn icon() -> Option<Retained<NSImage>> {
    const POINTS: f64 = 18.0;
    const PIXELS: isize = 36;
    // SAFETY: AppKit allocates the pixels (no planes passed in), 8-bit RGBA
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            PIXELS,
            PIXELS,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            PIXELS * 4,
            32,
        )
    }?;
    let data = rep.bitmapData();
    if data.is_null() {
        return None;
    }
    // SAFETY: the rep's own buffer, PIXELS × PIXELS × 4 bytes
    let pixels = unsafe { std::slice::from_raw_parts_mut(data, (PIXELS * PIXELS * 4) as usize) };
    // ARGB in; premultiplied RGBA out, as AppKit expects by default
    let argb = logo_argb(PIXELS as i32);
    for (dst, src) in pixels
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(argb.as_chunks::<4>().0)
    {
        let premultiply = |v: u8| (v as u16 * src[0] as u16 / 255) as u8;
        dst.copy_from_slice(&[
            premultiply(src[1]),
            premultiply(src[2]),
            premultiply(src[3]),
            src[0],
        ]);
    }
    rep.setSize(NSSize::new(POINTS, POINTS));
    let image = NSImage::initWithSize(NSImage::alloc(), NSSize::new(POINTS, POINTS));
    image.addRepresentation(&rep);
    Some(image)
}
